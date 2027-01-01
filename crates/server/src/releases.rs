//! Releases, their Media and their Tracks.
//!
//! A Release is Discurator's own record of a published edition of an
//! album, linked to at most one MusicBrainz release and at most one Discogs
//! release, each of which belongs to at most one Release. Its fields may be
//! pulled from either source ([`crate::pull`]), but they are owned here:
//! nothing overwrites them unasked. A Release without links is just as
//! valid.
//!
//! A Release has Media (the discs as published, numbered from 1), and each
//! Medium has Tracks (numbered from 1 within it). They are edited as a
//! whole: [`create`] and [`replace`] take the entire Release, Media and
//! Tracks included, in one transaction. Media and Tracks keep their ids
//! across edits when the input names them, because Discs (the physical
//! ones in Copies, #29) will reference Media and ripped files will reference
//! Tracks.
//!
//! The Release's title, and its Media's and Tracks' titles, are
//! [`Text`]s. Its Artist credit is required; a Track's is optional and
//! `None` means the Release's.
//!
//! A Release's Labels are an ordered list of entries, each a label and a
//! catalogue number, either of which may be empty (ADR 0020, #857). The
//! first is its main label, which `label` and `catalogue_number` read (they
//! are deprecated, and go in 2.0). A label is text, not an object of its
//! own. A write that sends `labels` stores that list; one that sends only
//! `label` and `catalogue_number`, as clients from before 1.6 do, changes
//! the first entry and keeps the rest ([`LabelsInput`]). Its Genres are an
//! ordered list too (#858), which the deprecated `genre` reads the first
//! of, and a write with only `genre` likewise changes the first and keeps
//! the rest ([`GenresInput`]).
//!
//! Deleting a Release deletes its Media and Tracks, and every Text and
//! Artist credit they own. Copies and their Discs ([`crate::copies`])
//! reference Releases and Media with `ON DELETE RESTRICT`: deleting a
//! Release that has Copies, or an edit that removes a Medium that Discs
//! copy, is a 409, as deleting a credited Artist is. An edit that adds a
//! Medium adds an ungraded Disc of it to every Copy of the Release.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{Acquire, PgConnection, PgPool, Postgres};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{
    artist_credits::{self, ArtistCredit, ArtistCreditId, ArtistCreditInput},
    auth::User,
    copies::{self, GenreCount},
    error::ApiError,
    formats::Format,
    history,
    images::{self, FrontImage},
    listing::SearchMatch,
    packaging::{Packaging, Part, ReleaseStatus},
    release_types::ReleaseType,
    rips::RipState,
    text::{self, Text, TextId},
};

/// The most Media a Release has.
pub const MEDIA_MAX: usize = 500;

/// The most Tracks a Medium has.
pub const TRACKS_MAX: usize = 999;

/// How many disc IDs a Medium may have. MusicBrainz's most pressed CDs have
/// a few dozen.
pub const DISC_IDS_MAX: usize = 100;

/// The longest label, catalogue number or genre, in characters.
pub const FIELD_MAX_CHARS: usize = 200;

/// The most Labels a Release has: a box set's catalogue numbers, one per
/// disc, are as many as its Media at most.
pub const LABELS_MAX: usize = MEDIA_MAX;

/// The most Genres a Release has.
pub const GENRES_MAX: usize = 100;

/// The longest barcode, in characters.
pub const BARCODE_MAX_CHARS: usize = 50;

/// The longest notes, in characters.
pub const NOTES_MAX_CHARS: usize = 10_000;

/// The longest Track number, in characters.
pub const NUMBER_MAX_CHARS: usize = 20;

/// A date at the precision known: a year (`1999`), a month (`1999-03`) or
/// a day (`1999-03-10`). It is kept at the precision given, never filled
/// in, and sorts chronologically as text, a year before any date within it.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ToSchema, sqlx::Type,
)]
#[serde(try_from = "String", into = "String")]
#[sqlx(transparent)]
#[schema(as = PartialDate, examples("1999", "1999-03", "1999-03-10"))]
pub struct PartialDate(String);

impl PartialDate {
    /// `YYYY`, `YYYY-MM` or `YYYY-MM-DD`, a real year (from 1), month and
    /// day. An error message otherwise.
    pub fn parse(input: &str) -> Result<Self, String> {
        let input = input.trim();
        let malformed = || format!("{input:?} is not a date: write YYYY, YYYY-MM or YYYY-MM-DD");
        let parts: Vec<&str> = input.split('-').collect();
        let digits = |part: &str, len: usize| {
            part.len() == len && part.bytes().all(|byte| byte.is_ascii_digit())
        };
        if parts.len() > 3 || !digits(parts[0], 4) || !parts[1..].iter().all(|p| digits(p, 2)) {
            return Err(malformed());
        }
        let number = |part: &str| part.parse::<u32>().map_err(|_| malformed());
        let year = number(parts[0])?;
        if year == 0 {
            return Err(format!("{input:?} is not a date: there is no year 0"));
        }
        if let Some(month) = parts.get(1) {
            let month = number(month)?;
            if !(1..=12).contains(&month) {
                return Err(format!(
                    "{input:?} is not a date: there is no month {month}"
                ));
            }
            if let Some(day) = parts.get(2) {
                let day = number(day)?;
                // The year has four digits, so it fits.
                if NaiveDate::from_ymd_opt(year as i32, month, day).is_none() {
                    return Err(format!(
                        "{input:?} is not a date: that month has no day {day}"
                    ));
                }
            }
        }
        Ok(Self(input.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for PartialDate {
    type Error = String;

    fn try_from(input: String) -> Result<Self, String> {
        Self::parse(&input)
    }
}

impl From<PartialDate> for String {
    fn from(date: PartialDate) -> Self {
        date.0
    }
}

/// One of a Release's Labels: a label and its catalogue number, as
/// printed, either of which may be empty (but not both).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ReleaseLabel {
    /// At most 200 characters. Left out, `null` or blank, none.
    #[serde(default)]
    #[schema(example = "EMI")]
    pub label: Option<String>,
    /// At most 200 characters. Left out, `null` or blank, none.
    #[serde(default)]
    #[schema(example = "TOCT-24067")]
    pub catalogue_number: Option<String>,
}

impl ReleaseLabel {
    pub fn new(label: Option<&str>, catalogue_number: Option<&str>) -> Self {
        Self {
            label: label.map(str::to_owned),
            catalogue_number: catalogue_number.map(str::to_owned),
        }
    }

    /// Whether it has neither side, which isn't an entry at all.
    pub fn is_empty(&self) -> bool {
        self.label.is_none() && self.catalogue_number.is_none()
    }
}

/// `labels` with its first entry, the main label, made `main`: replaced,
/// added in front when there is none, or removed when `main` is empty. The
/// rest stay. What a write that sends only `label` and `catalogue_number`
/// stores, and a Pull of either.
pub fn with_main_label(labels: &[ReleaseLabel], main: ReleaseLabel) -> Vec<ReleaseLabel> {
    let rest = labels.get(1..).unwrap_or_default();
    (!main.is_empty())
        .then_some(main)
        .into_iter()
        .chain(rest.iter().cloned())
        .collect()
}

/// A published edition of an album, with its Media and their Tracks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Release {
    pub id: i64,
    pub title: Text,
    pub artist_credit: ArtistCredit,
    pub date: Option<PartialDate>,
    /// Its labels and their catalogue numbers, in order: the first is the
    /// main label.
    pub labels: Vec<ReleaseLabel>,
    /// Deprecated: use `labels`. The main label's label: the first entry's.
    #[schema(deprecated)]
    pub label: Option<String>,
    /// Deprecated: use `labels`. The main label's catalogue number: the
    /// first entry's.
    #[schema(example = "TOCT-24067", deprecated)]
    pub catalogue_number: Option<String>,
    #[schema(example = "4988006173403")]
    pub barcode: Option<String>,
    /// An ISO 3166-1 alpha-2 code, or one of MusicBrainz's such as `XW`
    /// (worldwide) and `XE` (Europe).
    #[schema(example = "JP")]
    pub country: Option<String>,
    /// Its genres, in order: MusicBrainz's by votes, or Discogs' genres
    /// followed by its styles.
    #[schema(example = json!(["Rock", "Prog Rock"]))]
    pub genres: Vec<String>,
    /// Deprecated: use `genres`. The first of them.
    #[schema(deprecated)]
    pub genre: Option<String>,
    /// What kind of Release it is; `null` while unknown.
    pub release_type: Option<ReleaseType>,
    /// How it was published to hold its discs; `null` while unknown.
    pub packaging: Option<Packaging>,
    /// What it was published with on top of its packaging, each once.
    pub comes_with: Vec<Part>,
    /// Official, a promotion, a bootleg…; `null` while unknown.
    pub status: Option<ReleaseStatus>,
    /// When the album was first released, in any edition: MusicBrainz's
    /// release group's first release date, or the year of Discogs' master.
    pub original_date: Option<PartialDate>,
    pub notes: Option<String>,
    /// The MusicBrainz release it is, if known. No two Releases share one.
    pub musicbrainz_id: Option<Uuid>,
    /// Its MusicBrainz release's release group (`MUSICBRAINZ_RELEASEGROUPID`
    /// in its files' tags), if known. Set only from MusicBrainz: when the
    /// Release is made from it, or pulled from it; `null` once it is linked
    /// to another release, or to none, until it is pulled again.
    pub musicbrainz_release_group_id: Option<Uuid>,
    /// The Discogs release it is, if known. No two Releases share one.
    #[schema(example = 1_234_567)]
    pub discogs_id: Option<i64>,
    /// In position order.
    pub media: Vec<Medium>,
    /// Its front cover, if it has one (`/api/releases/{id}/images` has the
    /// rest).
    pub front_image: Option<FrontImage>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// How many times it has been saved: 1 when created, and one more with
    /// each change. Its `ETag` is this, quoted. Send that back as `If-Match`
    /// when replacing it, and the save is refused (412) if anyone changed it
    /// in between.
    #[schema(example = 3)]
    pub revision: i64,
}

/// One disc of a Release as published.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Medium {
    /// The same across edits of the Release that keep the Medium.
    pub id: i64,
    /// 1, 2, 3, … within the Release.
    pub position: i16,
    /// Its own title, such as "Bonus Disc", if it has one.
    pub title: Option<Text>,
    /// What kind of medium it is, as published. Its Discs are of it, and
    /// only CD Discs can be ripped.
    pub format: Format,
    /// The MusicBrainz disc IDs of its tables of contents: one per pressing
    /// that differs, so there may be several. Sorted.
    #[schema(example = json!(["lwHl8fGzJyLXQR33ug60E8jhf4k-"]))]
    pub disc_ids: Vec<String>,
    /// In position order.
    pub tracks: Vec<Track>,
}

/// One entry in a Medium's tracklist.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Track {
    /// The same across edits of the Release that keep the Track.
    pub id: i64,
    /// 1, 2, 3, … within the Medium.
    pub position: i16,
    /// As printed, such as `"7"` or `"A1"`.
    #[schema(example = "A1")]
    pub number: String,
    pub title: Text,
    /// The Track's own Artist credit; `null` means the Release's.
    pub artist_credit: Option<ArtistCredit>,
    /// In milliseconds, if known.
    #[schema(example = 296_000)]
    pub length_ms: Option<i32>,
    /// The MusicBrainz recording it is (`MUSICBRAINZ_TRACKID` in its file's
    /// tags), if known. Like the track ID, set only from MusicBrainz: when
    /// the Release is made from its release, or pulled from it (from the
    /// release's track at the Track's position); `null` on a Track added by
    /// hand, and once the Release is linked to another release, or to none.
    pub musicbrainz_recording_id: Option<Uuid>,
    /// The MusicBrainz track it is on its release (`MUSICBRAINZ_RELEASETRACKID`),
    /// if known.
    pub musicbrainz_track_id: Option<Uuid>,
    /// Its recording's ISRCs (#861): 12 letters and digits each, without
    /// hyphens. A recording may have several.
    #[schema(example = json!(["GBDJQ7900004"]))]
    pub isrcs: Vec<String>,
}

/// A Track's MusicBrainz IDs, as its release's track at its position has
/// them (#509). Only MusicBrainz sets them: a `PUT` can't.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TrackMusicBrainzIds {
    pub recording_id: Option<Uuid>,
    pub track_id: Option<Uuid>,
}

/// A Release in a list: everything but its notes and tracklist.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ReleaseSummary {
    pub id: i64,
    pub title: Text,
    pub artist_credit: ArtistCredit,
    pub date: Option<PartialDate>,
    /// Its labels and their catalogue numbers, in order: the first is the
    /// main label.
    pub labels: Vec<ReleaseLabel>,
    /// Deprecated: use `labels`. The first entry's label.
    #[schema(deprecated)]
    pub label: Option<String>,
    /// Deprecated: use `labels`. The first entry's catalogue number.
    #[schema(deprecated)]
    pub catalogue_number: Option<String>,
    pub barcode: Option<String>,
    pub country: Option<String>,
    /// Its genres, in order.
    pub genres: Vec<String>,
    /// Deprecated: use `genres`. The first of them.
    #[schema(deprecated)]
    pub genre: Option<String>,
    pub release_type: Option<ReleaseType>,
    pub packaging: Option<Packaging>,
    pub comes_with: Vec<Part>,
    pub status: Option<ReleaseStatus>,
    pub original_date: Option<PartialDate>,
    pub musicbrainz_id: Option<Uuid>,
    pub discogs_id: Option<i64>,
    /// How many Media it has.
    pub medium_count: i64,
    /// How many Tracks its Media have together.
    pub track_count: i64,
    /// Its front cover, if it has one, with its thumbnails.
    pub front_image: Option<FrontImage>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// Only in a list searched with `q`: the Media and Tracks that found
    /// it, best first, at most five, when they rank it above its own
    /// title, Artist credit, catalogue number and barcode. Empty when those
    /// matched as well, or better.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(required = false)]
    pub matched: Option<Vec<SearchMatch>>,
}

/// A page of Releases, and how many there are in all.
#[derive(Debug, Serialize, ToSchema)]
pub struct ReleasePage {
    pub releases: Vec<ReleaseSummary>,
    /// How many Releases the whole list (or search) has.
    pub total: i64,
    /// For each Release in `releases`, in the same order: its Copies in the
    /// Collections the list is scoped to (`collection_id`), or in every
    /// Collection the User may see (#263).
    pub copies: Vec<ReleaseCopies>,
    /// For each Release in `releases`, in the same order: the source it
    /// has a Suggested link waiting for, if any (#709).
    #[schema(required = false)]
    pub suggested_links: Vec<Option<crate::snapshots::Source>>,
}

/// A listed Release's Copies in the list's scope.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, ToSchema)]
pub struct ReleaseCopies {
    /// How many.
    pub count: i64,
    /// The best rip state among them (`not_ripped` when none is ripped);
    /// `null` without a physical Copy: a Digital Copy has none.
    pub rip_state: Option<RipState>,
}

/// How many Releases there are in a scope, for the Release list's summary
/// line (#263).
#[derive(Debug, Serialize, ToSchema)]
pub struct ReleaseListSummary {
    /// The Releases: those with a Copy in the Collections asked for, or
    /// every Release when none are.
    pub releases: i64,
    /// Their Copies, in the Collections asked for (or in every Collection
    /// the User may see).
    pub copies: i64,
    /// Of `releases`, those not linked to a MusicBrainz release
    /// (`has_musicbrainz=false` in the list).
    pub without_musicbrainz: i64,
    /// Of `releases`, those none of whose Copies there is ripped
    /// (`has_ripped_copy=false` in the list).
    pub without_ripped_copy: i64,
    /// Of `releases`, those with a Suggested link waiting (#709).
    #[schema(required = false)]
    pub suggested_links: i64,
    /// Their genres, ignoring case, the most Releases first: the list's
    /// `genre` filter's choices.
    pub genres: Vec<GenreCount>,
    /// The earliest year one of them came out; `null` when none has a
    /// date.
    pub year_min: Option<i32>,
    /// The latest year one of them came out.
    pub year_max: Option<i32>,
    /// Of `releases`, how many are in each Packaging, and without one
    /// (`packaging: null`), the most first (#878): the list's `packaging`
    /// and `packaging_unset` filters' choices.
    pub packagings: Vec<PackagingCount>,
    /// How many are of each release status, and without one, the most
    /// first: the `status` and `status_unset` filters' choices.
    pub statuses: Vec<StatusCount>,
    /// How many come with each part, and with nothing (`part: null`), in
    /// that order: the `comes_with` and `comes_with_nothing` filters'.
    pub comes_with: Vec<PartCount>,
}

/// A Packaging, or none set (`null`), and how many Releases are in it.
#[derive(Debug, Serialize, ToSchema)]
pub struct PackagingCount {
    pub packaging: Option<Packaging>,
    pub count: i64,
}

/// A release status, or none set (`null`), and how many Releases are of it.
#[derive(Debug, Serialize, ToSchema)]
pub struct StatusCount {
    pub status: Option<ReleaseStatus>,
    pub count: i64,
}

/// A part a Release comes with, or nothing (`null`), and how many Releases
/// do.
#[derive(Debug, Serialize, ToSchema)]
pub struct PartCount {
    pub part: Option<Part>,
    pub count: i64,
}

/// A Release to create, or everything about one to replace, Media and
/// Tracks included.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({
    "title": {"original": "初恋", "variants": [{"tag": "ja-Latn", "value": "Hatsukoi"}]},
    "artist_credit": {"entries": [{"artist_id": 1}]},
    "date": "2018-06-27",
    "labels": [{"label": "Epic Records Japan", "catalogue_number": "ESCL-5045"}],
    "country": "JP",
    "discogs_id": 12187231,
    "media": [{
        "position": 1,
        "tracks": [
            {"position": 1, "title": {"original": "Play A Love Song"}, "length_ms": 259000},
            {"position": 2, "title": {"original": "あなた", "variants": [{"tag": "ja-Latn", "value": "Anata"}]}},
        ],
    }],
}))]
pub struct ReleaseInput {
    pub title: Text,
    pub artist_credit: ArtistCreditInput,
    /// `YYYY`, `YYYY-MM` or `YYYY-MM-DD`. Left out or `null`, unknown.
    #[serde(default)]
    pub date: Option<PartialDate>,
    /// Its labels and their catalogue numbers, in order, the first the
    /// main label: at most 500, and an entry blank on both sides is left
    /// out. Given, it is the list, whatever `label` and `catalogue_number`
    /// say. Left out or `null`, those two say what the first entry is.
    #[serde(default)]
    pub labels: Option<Vec<ReleaseLabel>>,
    /// Deprecated: use `labels`. At most 200 characters. Left out, `null`
    /// or blank, none; likewise for the other plain strings. Without
    /// `labels`, it and `catalogue_number` are the first entry, replacing
    /// it (or removing it, when both are none), and the Release's other
    /// Labels stay.
    #[serde(default)]
    #[schema(deprecated)]
    pub label: Option<String>,
    /// Deprecated: use `labels`. At most 200 characters.
    #[serde(default)]
    #[schema(deprecated)]
    pub catalogue_number: Option<String>,
    /// At most 50 characters.
    #[serde(default)]
    pub barcode: Option<String>,
    /// An ISO 3166-1 alpha-2 code (or MusicBrainz's `XW`, `XE`, …), in
    /// either case.
    #[serde(default)]
    pub country: Option<String>,
    /// Its genres, in order: at most 100 of at most 200 characters each.
    /// A blank one is left out, and one given again (ignoring case) is kept
    /// once. Given, it is the list, whatever `genre` says. Left out or
    /// `null`, `genre` says what the first one is.
    #[serde(default)]
    pub genres: Option<Vec<String>>,
    /// Deprecated: use `genres`. At most 200 characters. Without `genres`,
    /// it replaces the first genre (or removes it, when none), and the
    /// Release's other genres stay.
    #[serde(default)]
    #[schema(deprecated)]
    pub genre: Option<String>,
    /// Left out or `null`, unknown.
    #[serde(default)]
    pub release_type: Option<ReleaseType>,
    /// Left out, the Release's own (none for a new one), so a client that
    /// doesn't know the field keeps it; `null`, none. Likewise
    /// `comes_with`, `status` and `original_date`.
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<Packaging>)]
    pub packaging: Option<Option<Packaging>>,
    /// Each part once.
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<Vec<Part>>)]
    pub comes_with: Option<Option<Vec<Part>>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<ReleaseStatus>)]
    pub status: Option<Option<ReleaseStatus>>,
    /// `YYYY`, `YYYY-MM` or `YYYY-MM-DD`.
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<PartialDate>)]
    pub original_date: Option<Option<PartialDate>>,
    /// At most 10,000 characters; may span lines.
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub musicbrainz_id: Option<Uuid>,
    /// A positive integer.
    #[serde(default)]
    pub discogs_id: Option<i64>,
    /// Read-only: a Release from a response can go back as input, and this
    /// is ignored. Only MusicBrainz sets it, on a pull or an import.
    #[serde(default)]
    #[schema(read_only)]
    pub musicbrainz_release_group_id: Option<Uuid>,
    /// The release group's MusicBrainz ID, which only a pull or an import
    /// from MusicBrainz sets, never a `PUT`: `None` keeps the Release's own
    /// (none, once `musicbrainz_id` changes), `Some` sets it.
    #[serde(skip)]
    pub musicbrainz_group: Option<Option<Uuid>>,
    /// Every Medium, positioned 1 to n with no gaps, in any order. Left
    /// out, none. On replace, a Medium the Release has and this leaves out
    /// is deleted with its Tracks.
    #[serde(default)]
    pub media: Vec<MediumInput>,
}

/// One Medium of a Release to store.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct MediumInput {
    /// On replace, the id of the Medium this is, to keep it (and anything
    /// referring to it); left out, a new Medium. Never given on create.
    #[serde(default)]
    pub id: Option<i64>,
    /// Its place in the Release, from 1.
    pub position: i64,
    #[serde(default)]
    pub title: Option<Text>,
    /// Left out or `null`: on replace, the Medium's own; for a new Medium,
    /// `cd`.
    #[serde(default)]
    pub format: Option<Format>,
    /// MusicBrainz disc IDs: 28 characters each, the last `-`. At most
    /// 100; one given twice is kept once. Left out, none.
    #[serde(default)]
    pub disc_ids: Vec<String>,
    /// Every Track, positioned 1 to n with no gaps, in any order.
    #[serde(default)]
    pub tracks: Vec<TrackInput>,
}

/// One Track of a Medium to store.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct TrackInput {
    /// On replace, the id of the Track this is, to keep it, from any of the
    /// Release's Media; left out, a new Track. Never given on create.
    #[serde(default)]
    pub id: Option<i64>,
    /// Its place in the Medium, from 1.
    pub position: i64,
    /// As printed, such as `"A1"`; at most 20 characters. Left out, `null`
    /// or blank, the position.
    #[serde(default)]
    pub number: Option<String>,
    pub title: Text,
    /// Left out or `null`, the Release's.
    #[serde(default)]
    pub artist_credit: Option<ArtistCreditInput>,
    /// In milliseconds, not negative. Left out or `null`, unknown.
    #[serde(default)]
    pub length_ms: Option<i64>,
    /// Read-only, like the track ID: a Track from a response can go back as
    /// input, and these are ignored. Only MusicBrainz sets them.
    #[serde(default)]
    #[schema(read_only)]
    pub musicbrainz_recording_id: Option<Uuid>,
    #[serde(default)]
    #[schema(read_only)]
    pub musicbrainz_track_id: Option<Uuid>,
    /// Its MusicBrainz IDs, which only a pull or an import from MusicBrainz
    /// sets, never a `PUT`: `None` keeps a kept Track's own (none, once the
    /// Release's `musicbrainz_id` changes) and gives a new one none, `Some`
    /// sets them.
    #[serde(skip)]
    pub musicbrainz: Option<TrackMusicBrainzIds>,
    /// Its ISRCs, at most 20: 12 letters and digits each, in either case,
    /// hyphens left out; one given twice is kept once. Left out, a kept
    /// Track keeps its own, so a client that doesn't know them keeps them,
    /// and a new one has none.
    #[serde(default)]
    pub isrcs: Option<Vec<String>>,
}

impl From<&Release> for ReleaseInput {
    /// The input that stores the Release as it is, keeping its Media and
    /// Tracks by id: what an edit of a few fields starts from.
    fn from(release: &Release) -> Self {
        Self {
            title: release.title.clone(),
            artist_credit: release.artist_credit.to_input(),
            date: release.date.clone(),
            labels: Some(release.labels.clone()),
            label: release.label.clone(),
            catalogue_number: release.catalogue_number.clone(),
            barcode: release.barcode.clone(),
            country: release.country.clone(),
            genres: Some(release.genres.clone()),
            genre: release.genre.clone(),
            release_type: release.release_type,
            packaging: Some(release.packaging),
            comes_with: Some(Some(release.comes_with.clone())),
            status: Some(release.status),
            original_date: Some(release.original_date.clone()),
            notes: release.notes.clone(),
            musicbrainz_id: release.musicbrainz_id,
            discogs_id: release.discogs_id,
            musicbrainz_release_group_id: None,
            musicbrainz_group: None,
            media: release
                .media
                .iter()
                .map(|medium| MediumInput {
                    id: Some(medium.id),
                    position: medium.position.into(),
                    title: medium.title.clone(),
                    format: Some(medium.format),
                    disc_ids: medium.disc_ids.clone(),
                    tracks: medium
                        .tracks
                        .iter()
                        .map(|track| TrackInput {
                            id: Some(track.id),
                            position: track.position.into(),
                            number: Some(track.number.clone()),
                            title: track.title.clone(),
                            artist_credit: track.artist_credit.as_ref().map(ArtistCredit::to_input),
                            length_ms: track.length_ms.map(i64::from),
                            musicbrainz_recording_id: None,
                            musicbrainz_track_id: None,
                            musicbrainz: None,
                            isrcs: Some(track.isrcs.clone()),
                        })
                        .collect(),
                })
                .collect(),
        }
    }
}

// --- Checking input ---

/// What a [`ReleaseInput`] stores, once checked. Media and Tracks are in
/// position order.
struct Checked<'a> {
    date: Option<&'a PartialDate>,
    labels: LabelsInput,
    barcode: Option<String>,
    country: Option<String>,
    genres: GenresInput,
    /// `None` keeps the Release's own; each part once, in order.
    comes_with: Option<Vec<Part>>,
    notes: Option<String>,
    media: Vec<CheckedMedium<'a>>,
}

struct CheckedMedium<'a> {
    id: Option<i64>,
    position: i16,
    title: Option<&'a Text>,
    /// `None` keeps a Medium's own, and makes a new one a CD.
    format: Option<Format>,
    /// Sorted, each once.
    disc_ids: Vec<String>,
    tracks: Vec<CheckedTrack<'a>>,
}

struct CheckedTrack<'a> {
    /// "Medium 2, Track 5", for error messages.
    location: String,
    id: Option<i64>,
    position: i16,
    number: String,
    title: &'a Text,
    artist_credit: Option<&'a ArtistCreditInput>,
    length_ms: Option<i32>,
    musicbrainz: Option<TrackMusicBrainzIds>,
    /// `None` keeps a kept Track's own.
    isrcs: Option<Vec<String>>,
}

/// Whether the input is for a new Release, whose Media and Tracks can't
/// have ids yet.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Create,
    Replace,
}

fn bad(message: impl Into<String>) -> ApiError {
    ApiError::BadRequest(message.into())
}

/// A `BadRequest` from storing part of the Release, saying which part.
fn at(location: &str, error: ApiError) -> ApiError {
    match error {
        ApiError::BadRequest(message) => bad(format!("{location}: {message}")),
        error => error,
    }
}

/// A plain string field: NFC-normalised and trimmed, `None` when blank, at
/// most `max` characters, and without control characters (but for line
/// breaks and tabs when `multiline`).
pub(crate) fn plain(
    value: Option<&str>,
    what: &str,
    max: usize,
    multiline: bool,
) -> Result<Option<String>, ApiError> {
    let Some(value) = value.and_then(text::normalise) else {
        return Ok(None);
    };
    if value.chars().count() > max {
        return Err(bad(format!("the {what} is longer than {max} characters")));
    }
    let allowed = |c: char| multiline && matches!(c, '\n' | '\r' | '\t');
    if value.chars().any(|c| c.is_control() && !allowed(c)) {
        return Err(bad(format!("the {what} has control characters")));
    }
    Ok(Some(value))
}

/// Check that `positions` are 1 to n, each once, and return them as
/// stored. `plural` names the items ("Media"), `parent` what holds them.
fn check_positions(positions: &[i64], plural: &str, parent: &str) -> Result<Vec<i16>, ApiError> {
    let count = positions.len();
    let mut seen = HashSet::with_capacity(count);
    positions
        .iter()
        .map(|&position| {
            if !(1..=count as i64).contains(&position) {
                return Err(bad(format!(
                    "{parent}'s {plural} are positioned 1 to {count} with no gaps, \
                     so {position} is out of place"
                )));
            }
            if !seen.insert(position) {
                return Err(bad(format!(
                    "{parent} has two {plural} at position {position}"
                )));
            }
            // Within 1..=count, which the caller keeps under i16::MAX.
            Ok(position as i16)
        })
        .collect()
}

/// The most ISRCs a Track has.
pub const ISRCS_MAX: usize = 20;

/// `value` as an ISRC is stored, if it is one: upper-cased, without
/// hyphens or spaces, two letters, three letters or digits, then seven
/// digits.
pub fn isrc(value: &str) -> Option<String> {
    let code: String = value
        .chars()
        .filter(|c| *c != '-' && !c.is_whitespace())
        .collect::<String>()
        .to_ascii_uppercase();
    let bytes = code.as_bytes();
    (bytes.len() == 12
        && bytes[..2].iter().all(u8::is_ascii_uppercase)
        && bytes[2..5].iter().all(u8::is_ascii_alphanumeric)
        && bytes[5..].iter().all(u8::is_ascii_digit))
    .then_some(code)
}

/// `given` as a Track's ISRCs, each once, in order.
fn check_isrcs(given: &[String]) -> Result<Vec<String>, String> {
    if given.len() > ISRCS_MAX {
        return Err(format!("a Track has at most {ISRCS_MAX} ISRCs"));
    }
    let mut isrcs: Vec<String> = Vec::with_capacity(given.len());
    for value in given {
        let code = isrc(value).ok_or_else(|| format!("{value:?} isn't an ISRC"))?;
        if !isrcs.contains(&code) {
            isrcs.push(code);
        }
    }
    Ok(isrcs)
}

/// A MusicBrainz disc ID: 27 characters of MusicBrainz's base64 alphabet
/// (`A–Z a–z 0–9 . _`) and a `-`.
pub(crate) fn is_disc_id(value: &str) -> bool {
    value.len() == 28
        && value.ends_with('-')
        && value[..27]
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_'))
}

/// What a write says of the Release's Labels, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LabelsInput {
    /// The whole list: `labels` was sent.
    List(Vec<ReleaseLabel>),
    /// Only the main label: `labels` wasn't sent, so `label` and
    /// `catalogue_number` are the first entry, and the rest stay
    /// ([`with_main_label`]).
    Main(ReleaseLabel),
}

impl LabelsInput {
    /// The Labels this leaves a Release that has `current`.
    pub fn apply(self, current: &[ReleaseLabel]) -> Vec<ReleaseLabel> {
        match self {
            Self::List(list) => list,
            Self::Main(main) => with_main_label(current, main),
        }
    }
}

/// `Some(None)` for `null`, so a field given as `null` can be told from one
/// left out.
fn nullable<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// What a write says of the Release's Genres, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GenresInput {
    /// The whole list: `genres` was sent.
    List(Vec<String>),
    /// Only the first: `genres` wasn't sent, so `genre` is the first
    /// genre, and the rest stay ([`with_main_genre`]).
    Main(Option<String>),
}

impl GenresInput {
    /// The Genres this leaves a Release that has `current`.
    pub fn apply(self, current: &[String]) -> Vec<String> {
        match self {
            Self::List(list) => list,
            Self::Main(main) => with_main_genre(current, main),
        }
    }
}

/// `genres` with its first made `main`: replaced, added in front when there
/// is none, or removed when `main` is none. The rest stay, without one
/// that is `main` again.
pub fn with_main_genre(genres: &[String], main: Option<String>) -> Vec<String> {
    let rest = genres.get(1..).unwrap_or_default();
    let mut list: Vec<String> = main.into_iter().collect();
    for genre in rest {
        if !list
            .iter()
            .any(|kept| kept.to_lowercase() == genre.to_lowercase())
        {
            list.push(genre.clone());
        }
    }
    list
}

/// `genres` in order, each once, ignoring case: what a source's list maps
/// to.
pub fn genre_list(genres: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut list: Vec<String> = Vec::new();
    for genre in genres {
        if !list
            .iter()
            .any(|kept| kept.to_lowercase() == genre.to_lowercase())
        {
            list.push(genre);
        }
    }
    list
}

fn check_genres(input: &ReleaseInput) -> Result<GenresInput, ApiError> {
    let Some(list) = &input.genres else {
        return Ok(GenresInput::Main(plain(
            input.genre.as_deref(),
            "Genre",
            FIELD_MAX_CHARS,
            false,
        )?));
    };
    if list.len() > GENRES_MAX {
        return Err(bad(format!("a Release has at most {GENRES_MAX} Genres")));
    }
    let mut checked: Vec<String> = Vec::with_capacity(list.len());
    for (genre, n) in list.iter().zip(1..) {
        let genre = plain(Some(genre), "Genre", FIELD_MAX_CHARS, false)
            .map_err(|error| bad(format!("Genre {n}: {error}")))?;
        if let Some(genre) = genre
            && !checked
                .iter()
                .any(|kept| kept.to_lowercase() == genre.to_lowercase())
        {
            checked.push(genre);
        }
    }
    Ok(GenresInput::List(checked))
}

/// One entry, checked: `at` says where, for errors ("Label 2").
fn check_label(entry: &ReleaseLabel, at: &str) -> Result<ReleaseLabel, ApiError> {
    let side = |value: &Option<String>, what: &str| {
        plain(value.as_deref(), what, FIELD_MAX_CHARS, false)
            .map_err(|error| bad(format!("{at}: {error}")))
    };
    Ok(ReleaseLabel {
        label: side(&entry.label, "Label")?,
        catalogue_number: side(&entry.catalogue_number, "catalogue number")?,
    })
}

fn check_labels(input: &ReleaseInput) -> Result<LabelsInput, ApiError> {
    let Some(list) = &input.labels else {
        return Ok(LabelsInput::Main(ReleaseLabel {
            label: plain(input.label.as_deref(), "Label", FIELD_MAX_CHARS, false)?,
            catalogue_number: plain(
                input.catalogue_number.as_deref(),
                "catalogue number",
                FIELD_MAX_CHARS,
                false,
            )?,
        }));
    };
    if list.len() > LABELS_MAX {
        return Err(bad(format!("a Release has at most {LABELS_MAX} Labels")));
    }
    let mut checked = Vec::with_capacity(list.len());
    for (entry, n) in list.iter().zip(1..) {
        let entry = check_label(entry, &format!("Label {n}"))?;
        if !entry.is_empty() {
            checked.push(entry);
        }
    }
    Ok(LabelsInput::List(checked))
}

fn check(input: &ReleaseInput, purpose: Purpose) -> Result<Checked<'_>, ApiError> {
    let labels = check_labels(input)?;
    let barcode = plain(
        input.barcode.as_deref(),
        "barcode",
        BARCODE_MAX_CHARS,
        false,
    )?;
    let genres = check_genres(input)?;
    let notes = plain(input.notes.as_deref(), "notes", NOTES_MAX_CHARS, true)?;
    let country = match input.country.as_deref().and_then(text::normalise) {
        None => None,
        Some(country) => {
            let country = country.to_ascii_uppercase();
            if country.len() != 2 || !country.bytes().all(|byte| byte.is_ascii_uppercase()) {
                return Err(bad(format!(
                    "the country {country:?} is not an ISO 3166-1 alpha-2 code, such as JP or GB"
                )));
            }
            Some(country)
        }
    };
    if input.discogs_id.is_some_and(|id| id <= 0) {
        return Err(bad("a Discogs release ID is a positive integer"));
    }

    if input.media.len() > MEDIA_MAX {
        return Err(bad(format!("a Release has at most {MEDIA_MAX} Media")));
    }
    let positions: Vec<i64> = input.media.iter().map(|medium| medium.position).collect();
    let positions = check_positions(&positions, "Media", "the Release")?;
    let mut medium_ids = HashSet::new();
    let mut track_ids = HashSet::new();
    let mut media = Vec::with_capacity(input.media.len());
    for (medium, position) in input.media.iter().zip(positions) {
        let parent = format!("Medium {position}");
        if let Some(id) = medium.id {
            if purpose == Purpose::Create {
                return Err(bad(format!(
                    "{parent} has an id, but a new Release's Media have none yet"
                )));
            }
            if !medium_ids.insert(id) {
                return Err(bad(format!("two Media have the id {id}")));
            }
        }
        if medium.disc_ids.len() > DISC_IDS_MAX {
            return Err(bad(format!(
                "{parent} has more than {DISC_IDS_MAX} disc IDs"
            )));
        }
        let mut disc_ids = medium
            .disc_ids
            .iter()
            .map(|disc_id| {
                let disc_id = disc_id.trim();
                if is_disc_id(disc_id) {
                    Ok(disc_id.to_owned())
                } else {
                    Err(bad(format!(
                        "{parent}: {disc_id:?} is not a MusicBrainz disc ID"
                    )))
                }
            })
            .collect::<Result<Vec<_>, _>>()?;
        disc_ids.sort();
        disc_ids.dedup();
        if medium.tracks.len() > TRACKS_MAX {
            return Err(bad(format!("{parent} has more than {TRACKS_MAX} Tracks")));
        }
        let positions: Vec<i64> = medium.tracks.iter().map(|track| track.position).collect();
        let positions = check_positions(&positions, "Tracks", &parent)?;
        let mut tracks = Vec::with_capacity(medium.tracks.len());
        for (track, position) in medium.tracks.iter().zip(positions) {
            let parent = format!("{parent}, Track {position}");
            if let Some(id) = track.id {
                if purpose == Purpose::Create {
                    return Err(bad(format!(
                        "{parent} has an id, but a new Release's Tracks have none yet"
                    )));
                }
                if !track_ids.insert(id) {
                    return Err(bad(format!("two Tracks have the id {id}")));
                }
            }
            let number = plain(track.number.as_deref(), "number", NUMBER_MAX_CHARS, false)
                .map_err(|error| bad(format!("{parent}: {error}")))?
                .unwrap_or_else(|| position.to_string());
            let length_ms = match track.length_ms {
                None => None,
                Some(length) => Some(i32::try_from(length).ok().filter(|&l| l >= 0).ok_or_else(
                    || {
                        bad(format!(
                            "{parent}: the length must be from 0 to {} milliseconds",
                            i32::MAX
                        ))
                    },
                )?),
            };
            let isrcs = match &track.isrcs {
                None => None,
                Some(given) => {
                    Some(check_isrcs(given).map_err(|error| bad(format!("{parent}: {error}")))?)
                }
            };
            tracks.push(CheckedTrack {
                isrcs,
                location: parent,
                id: track.id,
                position,
                number,
                title: &track.title,
                artist_credit: track.artist_credit.as_ref(),
                length_ms,
                musicbrainz: track.musicbrainz,
            });
        }
        tracks.sort_by_key(|track| track.position);
        media.push(CheckedMedium {
            id: medium.id,
            position,
            title: medium.title.as_ref(),
            format: medium.format,
            disc_ids,
            tracks,
        });
    }
    media.sort_by_key(|medium| medium.position);

    Ok(Checked {
        date: input.date.as_ref(),
        labels,
        barcode,
        country,
        genres,
        comes_with: input.comes_with.as_ref().map(|parts| {
            let mut parts = parts.clone().unwrap_or_default();
            parts.sort();
            parts.dedup();
            parts
        }),
        notes,
        media,
    })
}

// --- Reading ---

struct ReleaseRow {
    id: i64,
    title_id: TextId,
    artist_credit_id: ArtistCreditId,
    date: Option<PartialDate>,
    barcode: Option<String>,
    country: Option<String>,
    genres: Vec<String>,
    release_type: Option<ReleaseType>,
    packaging: Option<Packaging>,
    comes_with: Vec<Part>,
    status: Option<ReleaseStatus>,
    original_date: Option<PartialDate>,
    notes: Option<String>,
    musicbrainz_id: Option<Uuid>,
    musicbrainz_release_group_id: Option<Uuid>,
    discogs_id: Option<i64>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    revision: i64,
}

struct MediumRow {
    id: i64,
    release_id: i64,
    position: i16,
    title_id: Option<TextId>,
    format: Format,
}

struct TrackRow {
    id: i64,
    medium_id: i64,
    position: i16,
    number: String,
    title_id: TextId,
    artist_credit_id: Option<ArtistCreditId>,
    length_ms: Option<i32>,
    musicbrainz_recording_id: Option<Uuid>,
    musicbrainz_track_id: Option<Uuid>,
    isrcs: Vec<String>,
}

fn missing() -> sqlx::Error {
    sqlx::Error::RowNotFound
}

/// The Release `id` with its Media and Tracks, in a fixed number of
/// queries however many Tracks it has. `None` if there is no such Release.
pub async fn load(db: &mut PgConnection, id: i64) -> sqlx::Result<Option<Release>> {
    Ok(load_many(db, &[id]).await?.pop())
}

/// The Releases `ids` that exist, with their Media and Tracks, in the order
/// given, in a fixed number of queries however many there are.
pub async fn load_many(db: &mut PgConnection, ids: &[i64]) -> sqlx::Result<Vec<Release>> {
    let releases = sqlx::query_as!(
        ReleaseRow,
        r#"
        SELECT id, title_id AS "title_id: TextId",
               artist_credit_id AS "artist_credit_id: ArtistCreditId",
               date AS "date: PartialDate", barcode, country, genres,
               release_type AS "release_type: ReleaseType",
               packaging AS "packaging: Packaging", comes_with AS "comes_with: Vec<Part>",
               status AS "status: ReleaseStatus", original_date AS "original_date: PartialDate",
               notes, musicbrainz_id,
               musicbrainz_release_group_id, discogs_id, created_at, updated_at, revision
        FROM releases WHERE id = ANY ($1)
        "#,
        ids,
    )
    .fetch_all(&mut *db)
    .await?;
    if releases.is_empty() {
        return Ok(Vec::new());
    }
    let mut labels = labels_of(&mut *db, ids).await?;
    let media = sqlx::query_as!(
        MediumRow,
        r#"
        SELECT id, release_id, position, title_id AS "title_id: TextId",
               format AS "format: Format"
        FROM media WHERE release_id = ANY ($1)
        ORDER BY release_id, position
        "#,
        ids,
    )
    .fetch_all(&mut *db)
    .await?;
    let mut disc_ids: HashMap<i64, Vec<String>> = HashMap::new();
    for row in sqlx::query!(
        r#"
        SELECT d.medium_id, d.disc_id
        FROM medium_disc_ids d JOIN media m ON m.id = d.medium_id
        WHERE m.release_id = ANY ($1)
        ORDER BY d.medium_id, d.disc_id
        "#,
        ids,
    )
    .fetch_all(&mut *db)
    .await?
    {
        disc_ids.entry(row.medium_id).or_default().push(row.disc_id);
    }
    let tracks = sqlx::query_as!(
        TrackRow,
        r#"
        SELECT t.id, t.medium_id, t.position, t.number, t.title_id AS "title_id: TextId",
               t.artist_credit_id AS "artist_credit_id: ArtistCreditId", t.length_ms,
               t.musicbrainz_recording_id, t.musicbrainz_track_id, t.isrcs
        FROM tracks t JOIN media m ON m.id = t.medium_id
        WHERE m.release_id = ANY ($1)
        ORDER BY t.medium_id, t.position
        "#,
        ids,
    )
    .fetch_all(&mut *db)
    .await?;

    let text_ids: Vec<TextId> = releases
        .iter()
        .map(|release| release.title_id)
        .chain(media.iter().filter_map(|medium| medium.title_id))
        .chain(tracks.iter().map(|track| track.title_id))
        .collect();
    let credit_ids: Vec<ArtistCreditId> = releases
        .iter()
        .map(|release| release.artist_credit_id)
        .chain(tracks.iter().filter_map(|track| track.artist_credit_id))
        .collect();
    let mut texts = text::store::load_many(&mut *db, &text_ids).await?;
    let mut credits = artist_credits::load_many(&mut *db, &credit_ids).await?;
    let mut fronts: HashMap<i64, FrontImage> = images::fronts(db, ids)
        .await?
        .into_iter()
        .map(|(release_id, front)| {
            let image = FrontImage::new(front.image_id, front.sha256, front.width, front.height);
            (release_id, image)
        })
        .collect();

    let mut tracklists: HashMap<i64, Vec<Track>> = HashMap::new();
    for track in tracks {
        let artist_credit = match track.artist_credit_id {
            Some(id) => Some(credits.remove(&id).ok_or_else(missing)?),
            None => None,
        };
        tracklists.entry(track.medium_id).or_default().push(Track {
            id: track.id,
            position: track.position,
            number: track.number,
            title: texts.remove(&track.title_id).ok_or_else(missing)?,
            artist_credit,
            length_ms: track.length_ms,
            musicbrainz_recording_id: track.musicbrainz_recording_id,
            musicbrainz_track_id: track.musicbrainz_track_id,
            isrcs: track.isrcs,
        });
    }
    let mut media_of: HashMap<i64, Vec<Medium>> = HashMap::new();
    for medium in media {
        media_of.entry(medium.release_id).or_default().push(Medium {
            id: medium.id,
            position: medium.position,
            title: match medium.title_id {
                Some(id) => Some(texts.remove(&id).ok_or_else(missing)?),
                None => None,
            },
            format: medium.format,
            disc_ids: disc_ids.remove(&medium.id).unwrap_or_default(),
            tracks: tracklists.remove(&medium.id).unwrap_or_default(),
        });
    }
    let mut loaded: HashMap<i64, Release> = HashMap::with_capacity(releases.len());
    for release in releases {
        loaded.insert(
            release.id,
            Release {
                id: release.id,
                title: texts.remove(&release.title_id).ok_or_else(missing)?,
                artist_credit: credits
                    .remove(&release.artist_credit_id)
                    .ok_or_else(missing)?,
                date: release.date,
                labels: labels.remove(&release.id).unwrap_or_default(),
                label: None,
                catalogue_number: None,
                barcode: release.barcode,
                country: release.country,
                genre: release.genres.first().cloned(),
                genres: release.genres,
                release_type: release.release_type,
                packaging: release.packaging,
                comes_with: release.comes_with,
                status: release.status,
                original_date: release.original_date,
                notes: release.notes,
                musicbrainz_id: release.musicbrainz_id,
                musicbrainz_release_group_id: release.musicbrainz_release_group_id,
                discogs_id: release.discogs_id,
                media: media_of.remove(&release.id).unwrap_or_default(),
                front_image: fronts.remove(&release.id),
                created_at: release.created_at,
                updated_at: release.updated_at,
                revision: release.revision,
            },
        );
    }
    Ok(ids
        .iter()
        .filter_map(|id| loaded.remove(id))
        .map(|mut release| {
            (release.label, release.catalogue_number) = main_label(&release.labels);
            release
        })
        .collect())
}

/// The main label's two sides, as the deprecated `label` and
/// `catalogue_number` read them.
fn main_label(labels: &[ReleaseLabel]) -> (Option<String>, Option<String>) {
    labels.first().map_or((None, None), |main| {
        (main.label.clone(), main.catalogue_number.clone())
    })
}

/// The Labels of the Releases `ids`, in order, by Release; one with none
/// is left out.
pub async fn labels_of(
    db: &mut PgConnection,
    ids: &[i64],
) -> sqlx::Result<HashMap<i64, Vec<ReleaseLabel>>> {
    let mut labels: HashMap<i64, Vec<ReleaseLabel>> = HashMap::new();
    for row in sqlx::query!(
        r#"
        SELECT release_id, label, catalogue_number FROM release_labels
        WHERE release_id = ANY ($1)
        ORDER BY release_id, position
        "#,
        ids,
    )
    .fetch_all(db)
    .await?
    {
        labels
            .entry(row.release_id)
            .or_default()
            .push(ReleaseLabel {
                label: row.label,
                catalogue_number: row.catalogue_number,
            });
    }
    Ok(labels)
}

/// Store `labels` as the Release `id`'s, in place of what it had.
async fn store_labels(db: &mut PgConnection, id: i64, labels: &[ReleaseLabel]) -> sqlx::Result<()> {
    sqlx::query!("DELETE FROM release_labels WHERE release_id = $1", id)
        .execute(&mut *db)
        .await?;
    let (names, numbers): (Vec<Option<String>>, Vec<Option<String>>) = labels
        .iter()
        .map(|entry| (entry.label.clone(), entry.catalogue_number.clone()))
        .unzip();
    sqlx::query!(
        r#"
        INSERT INTO release_labels (release_id, position, label, catalogue_number)
        SELECT $1, position, label, catalogue_number
        FROM unnest($2::text[], $3::text[]) WITH ORDINALITY AS l (label, catalogue_number, position)
        "#,
        id,
        &names as &[Option<String>],
        &numbers as &[Option<String>],
    )
    .execute(db)
    .await?;
    Ok(())
}

pub async fn get(db: &PgPool, id: i64) -> sqlx::Result<Option<Release>> {
    let mut conn = db.acquire().await?;
    load(&mut conn, id).await
}

struct SummaryRow {
    id: i64,
    title_id: TextId,
    artist_credit_id: ArtistCreditId,
    date: Option<PartialDate>,
    barcode: Option<String>,
    country: Option<String>,
    genres: Vec<String>,
    release_type: Option<ReleaseType>,
    packaging: Option<Packaging>,
    comes_with: Vec<Part>,
    status: Option<ReleaseStatus>,
    original_date: Option<PartialDate>,
    musicbrainz_id: Option<Uuid>,
    discogs_id: Option<i64>,
    medium_count: i64,
    track_count: i64,
    front_id: Option<i64>,
    front_sha256: Option<String>,
    front_width: Option<i32>,
    front_height: Option<i32>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

/// The Releases whose own title or Artist credit contains `q`, ignoring case
/// and accents (`search_fold`), for lists of what is to become one or to be
/// linked (#1236): the title's and each credited name's Original and
/// Variants, the names they are credited as, and the credit as it reads.
pub async fn named(db: &mut PgConnection, q: &str) -> sqlx::Result<Vec<i64>> {
    sqlx::query_scalar!(
        r#"WITH found AS (
               SELECT t.id FROM texts t
               WHERE strpos(t.original_folded, (SELECT search_fold($1))) > 0
               UNION
               SELECT v.text_id FROM text_variants v
               WHERE strpos(v.value_folded, (SELECT search_fold($1))) > 0
           ), credited AS (
               SELECT e.credit_id
               FROM artist_credit_entries e JOIN artists a ON a.id = e.artist_id
               JOIN texts n ON n.id = a.name_id
               LEFT JOIN texts c ON c.id = e.credited_name_id
               GROUP BY e.credit_id
               HAVING bool_or(a.name_id IN (SELECT id FROM found))
                   OR bool_or(e.credited_name_id IN (SELECT id FROM found))
                   OR strpos(string_agg(coalesce(c.original_folded, n.original_folded)
                                            || lower(e.join_phrase), '' ORDER BY e.position),
                             (SELECT search_fold($1))) > 0
           )
           SELECT r.id FROM releases r
           WHERE r.title_id IN (SELECT id FROM found)
              OR r.artist_credit_id IN (SELECT credit_id FROM credited)"#,
        q
    )
    .fetch_all(db)
    .await
}

/// The summaries of the Releases `ids` that exist, by id, in a fixed number
/// of queries.
pub async fn summaries(
    db: &mut PgConnection,
    ids: &[i64],
) -> sqlx::Result<HashMap<i64, ReleaseSummary>> {
    let rows = sqlx::query_as!(
        SummaryRow,
        r#"
        SELECT r.id, r.title_id AS "title_id: TextId",
               r.artist_credit_id AS "artist_credit_id: ArtistCreditId",
               r.date AS "date: PartialDate", r.barcode,
               r.country, r.genres, r.release_type AS "release_type: ReleaseType",
               r.packaging AS "packaging: Packaging", r.comes_with AS "comes_with: Vec<Part>",
               r.status AS "status: ReleaseStatus",
               r.original_date AS "original_date: PartialDate",
               r.musicbrainz_id, r.discogs_id,
               (SELECT count(*) FROM media m WHERE m.release_id = r.id) AS "medium_count!",
               (SELECT count(*) FROM tracks tr JOIN media m ON m.id = tr.medium_id
                WHERE m.release_id = r.id) AS "track_count!",
               fi.id AS "front_id?", fi.sha256 AS "front_sha256?",
               ff.width AS "front_width?", ff.height AS "front_height?",
               r.created_at, r.updated_at
        FROM releases r
        LEFT JOIN release_images fi ON fi.release_id = r.id AND fi.kind = 'front'
        LEFT JOIN image_files ff ON ff.sha256 = fi.sha256
        WHERE r.id = ANY ($1)
        "#,
        ids,
    )
    .fetch_all(&mut *db)
    .await?;
    Ok(summaries_of(db, rows)
        .await?
        .into_iter()
        .map(|summary| (summary.id, summary))
        .collect())
}

/// `rows` as summaries, in the same order, their titles and credits loaded
/// with one query each.
async fn summaries_of(
    db: &mut PgConnection,
    rows: Vec<SummaryRow>,
) -> sqlx::Result<Vec<ReleaseSummary>> {
    let text_ids: Vec<TextId> = rows.iter().map(|row| row.title_id).collect();
    let credit_ids: Vec<ArtistCreditId> = rows.iter().map(|row| row.artist_credit_id).collect();
    let mut texts = text::store::load_many(&mut *db, &text_ids).await?;
    let mut credits = artist_credits::load_many(&mut *db, &credit_ids).await?;
    let ids: Vec<i64> = rows.iter().map(|row| row.id).collect();
    let mut labels = labels_of(db, &ids).await?;
    rows.into_iter()
        .map(|row| {
            let labels = labels.remove(&row.id).unwrap_or_default();
            let (label, catalogue_number) = main_label(&labels);
            Ok(ReleaseSummary {
                id: row.id,
                title: texts.remove(&row.title_id).ok_or_else(missing)?,
                artist_credit: credits.remove(&row.artist_credit_id).ok_or_else(missing)?,
                date: row.date,
                labels,
                label,
                catalogue_number,
                barcode: row.barcode,
                country: row.country,
                genre: row.genres.first().cloned(),
                genres: row.genres,
                release_type: row.release_type,
                packaging: row.packaging,
                comes_with: row.comes_with,
                status: row.status,
                original_date: row.original_date,
                musicbrainz_id: row.musicbrainz_id,
                discogs_id: row.discogs_id,
                medium_count: row.medium_count,
                track_count: row.track_count,
                front_image: match (
                    row.front_id,
                    row.front_sha256,
                    row.front_width,
                    row.front_height,
                ) {
                    (Some(id), Some(sha256), Some(width), Some(height)) => {
                        Some(FrontImage::new(id, sha256, width, height))
                    }
                    _ => None,
                },
                created_at: row.created_at,
                updated_at: row.updated_at,
                matched: None,
            })
        })
        .collect()
}

// --- Writing ---

/// Create a Release with its Media and Tracks, in one transaction.
/// `BadRequest` for invalid input (including Media or Tracks with ids, and
/// credits naming Artists that don't exist), and `Conflict` when another
/// Release has its MusicBrainz or Discogs ID.
///
/// `db` is a pool, or a connection in a transaction, which this joins with a
/// savepoint.
pub async fn create<'c>(
    db: impl Acquire<'c, Database = Postgres>,
    input: &ReleaseInput,
) -> Result<Release, ApiError> {
    let checked = check(input, Purpose::Create)?;
    let mut tx = db.begin().await?;
    let title_id = text::store::insert(&mut *tx, &input.title).await?;
    let artist_credit_id = artist_credits::insert(&mut tx, &input.artist_credit).await?;
    let id = sqlx::query_scalar!(
        r#"
        INSERT INTO releases (id, title_id, artist_credit_id, date,
                              barcode, country, genres, notes, musicbrainz_id, discogs_id,
                              release_type, musicbrainz_release_group_id,
                              packaging, comes_with, status, original_date)
        OVERRIDING SYSTEM VALUE
        VALUES (coalesce($12, nextval(pg_get_serial_sequence('releases', 'id'))),
                $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $13, $14, $15, $16)
        RETURNING id
        "#,
        title_id as TextId,
        artist_credit_id as ArtistCreditId,
        checked.date.map(PartialDate::as_str),
        checked.barcode,
        checked.country,
        &checked.genres.clone().apply(&[]),
        checked.notes,
        input.musicbrainz_id,
        input.discogs_id,
        input.release_type as Option<ReleaseType>,
        input.musicbrainz_group.flatten(),
        history::restore::id(history::Kind::Release),
        input.packaging.flatten() as Option<Packaging>,
        &checked.comes_with.clone().unwrap_or_default() as &[Part],
        input.status.flatten() as Option<ReleaseStatus>,
        input
            .original_date
            .as_ref()
            .and_then(Option::as_ref)
            .map(PartialDate::as_str),
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| external_id_taken(error, input))?;
    store_labels(&mut tx, id, &checked.labels.clone().apply(&[])).await?;
    for medium in &checked.media {
        let medium_id = insert_medium(&mut tx, id, medium).await?;
        for track in &medium.tracks {
            insert_track(&mut tx, medium_id, track).await?;
        }
    }
    history::Tracker::of_created(history::Kind::Release, &[id])
        .record(&mut tx)
        .await?;
    let release = load(&mut tx, id).await?.ok_or_else(missing)?;
    tx.commit().await?;
    Ok(release)
}

pub use crate::revision::Expected;

/// Replace everything about the Release `id` with `input`, Media and
/// Tracks included, in one transaction, if it exists. Media and Tracks the
/// input gives ids for are kept (a Track may move to another Medium);
/// those without are new; those the Release has and the input leaves out
/// are deleted, with their titles and credits. Errors as for [`create`],
/// `BadRequest` for an id that isn't one of this Release's, and
/// `PreconditionFailed` when `expected` doesn't hold. A `Conflict` over a
/// Medium that Copies have Discs of counts only the Copies `user` may see.
pub async fn replace<'c>(
    db: impl Acquire<'c, Database = Postgres>,
    user: &User,
    id: i64,
    input: &ReleaseInput,
    expected: Expected<'_>,
) -> Result<Option<Release>, ApiError> {
    let checked = check(input, Purpose::Replace)?;
    let mut tx = db.begin().await?;
    let Some(current) = sqlx::query!(
        r#"
        SELECT title_id AS "title_id: TextId",
               artist_credit_id AS "artist_credit_id: ArtistCreditId", revision, musicbrainz_id,
               genres
        FROM releases WHERE id = $1 FOR UPDATE
        "#,
        id,
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(None);
    };
    expected.check("Release", current.revision)?;
    // MusicBrainz's IDs are of the release it is linked to: linked to
    // another, or to none, it has none until it is pulled.
    let relinked = current.musicbrainz_id != input.musicbrainz_id;
    let group_id = input.musicbrainz_group.or(relinked.then_some(None));
    let history = history::Tracker::of(&mut tx, history::Kind::Release, &[id]).await?;
    text::store::replace(&mut tx, current.title_id, &input.title).await?;
    artist_credits::replace(&mut tx, current.artist_credit_id, &input.artist_credit).await?;
    sqlx::query!(
        r#"
        UPDATE releases
        SET date = $2, barcode = $3, country = $4,
            genres = $5, notes = $6, musicbrainz_id = $7, discogs_id = $8, release_type = $9,
            musicbrainz_release_group_id = CASE WHEN $10 THEN $11::uuid
                                                ELSE musicbrainz_release_group_id END,
            packaging = CASE WHEN $12 THEN $13 ELSE packaging END,
            comes_with = coalesce($14, comes_with),
            status = CASE WHEN $15 THEN $16 ELSE status END,
            original_date = CASE WHEN $17 THEN $18 ELSE original_date END,
            updated_at = now(), revision = revision + 1
        WHERE id = $1
        "#,
        id,
        checked.date.map(PartialDate::as_str),
        checked.barcode,
        checked.country,
        &checked.genres.clone().apply(&current.genres),
        checked.notes,
        input.musicbrainz_id,
        input.discogs_id,
        input.release_type as Option<ReleaseType>,
        group_id.is_some(),
        group_id.flatten(),
        input.packaging.is_some(),
        input.packaging.flatten() as Option<Packaging>,
        checked.comes_with.as_deref() as Option<&[Part]>,
        input.status.is_some(),
        input.status.flatten() as Option<ReleaseStatus>,
        input.original_date.is_some(),
        input
            .original_date
            .as_ref()
            .and_then(Option::as_ref)
            .map(PartialDate::as_str),
    )
    .execute(&mut *tx)
    .await
    .map_err(|error| external_id_taken(error, input))?;
    let labels = match &checked.labels {
        LabelsInput::List(list) => list.clone(),
        LabelsInput::Main(_) => {
            let current = labels_of(&mut tx, &[id])
                .await?
                .remove(&id)
                .unwrap_or_default();
            checked.labels.clone().apply(&current)
        }
    };
    store_labels(&mut tx, id, &labels).await?;

    // What the Release has now. Its row lock keeps other edits out.
    let mut old_media: HashMap<i64, Option<TextId>> = sqlx::query!(
        r#"SELECT id, title_id AS "title_id: TextId" FROM media WHERE release_id = $1"#,
        id,
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|row| (row.id, row.title_id))
    .collect();
    let mut old_tracks: HashMap<i64, (TextId, Option<ArtistCreditId>)> = sqlx::query!(
        r#"
        SELECT t.id, t.title_id AS "title_id: TextId",
               t.artist_credit_id AS "artist_credit_id: ArtistCreditId"
        FROM tracks t JOIN media m ON m.id = t.medium_id
        WHERE m.release_id = $1
        "#,
        id,
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|row| (row.id, (row.title_id, row.artist_credit_id)))
    .collect();

    for medium in &checked.media {
        let medium_id = match medium.id {
            None => insert_medium(&mut tx, id, medium).await?,
            Some(medium_id) => {
                let title_id = old_media.remove(&medium_id).ok_or_else(|| {
                    bad(format!(
                        "Medium {}: the Release has no Medium with the id {medium_id}",
                        medium.position
                    ))
                })?;
                update_medium(&mut tx, medium_id, title_id, medium).await?;
                medium_id
            }
        };
        for track in &medium.tracks {
            match track.id {
                None => {
                    insert_track(&mut tx, medium_id, track).await?;
                }
                Some(track_id) => {
                    let (title_id, credit_id) = old_tracks.remove(&track_id).ok_or_else(|| {
                        bad(format!(
                            "Medium {}, Track {}: the Release has no Track with the id \
                             {track_id}",
                            medium.position, track.position
                        ))
                    })?;
                    let musicbrainz = track
                        .musicbrainz
                        .or(relinked.then(TrackMusicBrainzIds::default));
                    update_track(
                        &mut tx,
                        track_id,
                        medium_id,
                        (title_id, credit_id),
                        musicbrainz,
                        track,
                    )
                    .await?;
                }
            }
        }
    }
    // What is left wasn't kept. Tracks first: a kept Track may have moved
    // off a Medium that is going. The rows' triggers delete their texts
    // and credits.
    let gone_tracks: Vec<i64> = old_tracks.into_keys().collect();
    sqlx::query!("DELETE FROM tracks WHERE id = ANY ($1)", &gone_tracks)
        .execute(&mut *tx)
        .await?;
    let gone_media: Vec<i64> = old_media.into_keys().collect();
    copies::check_media_removable(&mut tx, user, &gone_media).await?;
    // Their images stay, as the Release's own.
    images::detach_media(&mut tx, id, &gone_media).await?;
    sqlx::query!("DELETE FROM media WHERE id = ANY ($1)", &gone_media)
        .execute(&mut *tx)
        .await
        .map_err(copies::medium_copied)?;

    history.record(&mut tx).await?;
    let release = load(&mut tx, id).await?.ok_or_else(missing)?;
    tx.commit().await?;
    Ok(Some(release))
}

/// What deleting a Release changed besides.
pub struct DeletedRelease {
    /// The following libraries that had Holdings of it, which are Removed
    /// Holdings now.
    pub following: Vec<i64>,
}

/// Delete the Release `id` with its Media and Tracks, and every Text and
/// Artist credit they own. `None` if there was no such Release; `Conflict`
/// while it has Copies, or Holdings in ordinary libraries.
pub async fn delete(db: &PgPool, user: &User, id: i64) -> Result<Option<DeletedRelease>, ApiError> {
    let mut tx = db.begin().await?;
    let following = crate::following::forget_release(&mut tx, id).await?;
    sqlx::query!("SELECT id FROM releases WHERE id = $1 FOR UPDATE", id)
        .fetch_optional(&mut *tx)
        .await?;
    let history = history::Tracker::of(&mut tx, history::Kind::Release, &[id]).await?;
    let deleted = sqlx::query!("DELETE FROM releases WHERE id = $1", id)
        .execute(&mut *tx)
        .await;
    if let Ok(result) = &deleted
        && result.rows_affected() > 0
    {
        history.record(&mut tx).await?;
        tx.commit().await?;
    } else {
        // Rolled back before the answer is worked out on other connections.
        drop(tx);
    }
    match deleted {
        Ok(result) => Ok((result.rows_affected() > 0).then_some(DeletedRelease { following })),
        Err(sqlx::Error::Database(error))
            if matches!(
                error.constraint(),
                Some(copies::COPIES_RELEASE_FKEY | copies::DISCS_MEDIUM_FKEY)
            ) =>
        {
            // Only the Copies the User may see are counted: how many others
            // there are is their Collections' to tell (#422).
            let copies = sqlx::query!(
                r#"
                SELECT count(*) FILTER (
                           WHERE access_to_collection(collection_id, $2, $3) >= 'view'
                       ) AS "seen!",
                       count(*) AS "all!"
                FROM copies WHERE release_id = $1
                "#,
                id,
                user.id,
                user.is_admin,
            )
            .fetch_one(db)
            .await?;
            Err(ApiError::Conflict(copies_message(copies.seen, copies.all)))
        }
        Err(sqlx::Error::Database(error))
            if error.constraint() == Some(crate::holdings::HOLDINGS_RELEASE_FKEY) =>
        {
            Err(ApiError::Conflict(HAS_HOLDINGS.to_owned()))
        }
        Err(error) => Err(error.into()),
    }
}

/// Why a Release wasn't deleted with the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseKeptReason {
    /// It has Copies, which are deleted first.
    HasCopies,
    /// It has files in Media libraries (Holdings).
    HasFiles,
}

/// A Release that deleting several left as it was.
#[derive(Debug, Serialize, ToSchema)]
pub struct KeptRelease {
    pub release: ReleaseSummary,
    pub reason: ReleaseKeptReason,
    /// The reason in words. It counts only the Copies the User may see.
    #[schema(example = "the Release has 2 Copies; delete them first")]
    pub message: String,
}

/// What deleting several Releases at once did, or with `dry_run` would do.
#[derive(Debug, Serialize, ToSchema)]
pub struct ReleasesDeleted {
    /// The Releases deleted, in the order they were given.
    pub deleted: Vec<i64>,
    /// Those left as they were, and why, in the order they were given. An
    /// id with no Release is in neither list.
    pub kept: Vec<KeptRelease>,
}

/// Delete those of the Releases `ids` that have neither Copies nor
/// Holdings, in one transaction, and say which were left and why. With
/// `dry_run` nothing changes, and the answer is what it would do now.
///
/// [`delete`] does delete a Release whose only Holdings are in following
/// libraries, whose Agents then delete the files. This leaves those too: no
/// file goes because of a list's selection, and undoing it brings back all
/// there was (#1304).
pub async fn delete_many(
    db: &PgPool,
    user: &User,
    ids: &[i64],
    dry_run: bool,
) -> Result<ReleasesDeleted, ApiError> {
    let mut tx = db.begin().await?;
    // Locked before the checks: a Copy or a Holding being added holds its
    // Release until it commits, so they see it, and one that comes later
    // finds no Release.
    let mut found: HashSet<i64> = sqlx::query_scalar!(
        "SELECT id FROM releases WHERE id = ANY ($1) ORDER BY id FOR UPDATE",
        ids
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .collect();
    let copies: HashMap<i64, (i64, i64)> = sqlx::query!(
        r#"
        SELECT release_id,
               count(*) FILTER (
                   WHERE access_to_collection(collection_id, $2, $3) >= 'view'
               ) AS "seen!",
               count(*) AS "all!"
        FROM copies WHERE release_id = ANY ($1)
        GROUP BY release_id
        "#,
        ids,
        user.id,
        user.is_admin,
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|row| (row.release_id, (row.seen, row.all)))
    .collect();
    let held: HashSet<i64> = sqlx::query_scalar!(
        "SELECT DISTINCT release_id FROM holdings WHERE release_id = ANY ($1)",
        ids
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .collect();
    let mut summaries = summaries(&mut tx, ids).await?;
    let mut deleted = Vec::new();
    let mut kept = Vec::new();
    for id in ids {
        // Taken out, so an id given twice counts once.
        if !found.remove(id) {
            continue;
        }
        let (reason, message) = if let Some((seen, all)) = copies.get(id) {
            (ReleaseKeptReason::HasCopies, copies_message(*seen, *all))
        } else if held.contains(id) {
            (ReleaseKeptReason::HasFiles, HAS_HOLDINGS.to_owned())
        } else {
            deleted.push(*id);
            continue;
        };
        kept.push(KeptRelease {
            release: summaries.remove(id).ok_or(sqlx::Error::RowNotFound)?,
            reason,
            message,
        });
    }
    if !dry_run && !deleted.is_empty() {
        let history = history::Tracker::of(&mut tx, history::Kind::Release, &deleted).await?;
        sqlx::query!("DELETE FROM releases WHERE id = ANY ($1)", &deleted)
            .execute(&mut *tx)
            .await?;
        history.record(&mut tx).await?;
    }
    tx.commit().await?;
    Ok(ReleasesDeleted { deleted, kept })
}

/// Why a Release with Holdings can't be deleted.
const HAS_HOLDINGS: &str = "the Release has files in Media libraries (Holdings)";

/// Why a Release with Copies can't be deleted, for a User who may see
/// `seen` of its `all` Copies: never how many they can't see.
fn copies_message(seen: i64, all: i64) -> String {
    let then = if seen == all {
        if seen == 1 {
            "delete it first"
        } else {
            "delete them first"
        }
    } else if seen == 0 {
        "they must be deleted first"
    } else {
        "all of them must be deleted first"
    };
    format!("the Release has {}; {then}", copies::seen_of(seen, all))
}

async fn insert_medium(
    db: &mut PgConnection,
    release_id: i64,
    medium: &CheckedMedium<'_>,
) -> Result<i64, ApiError> {
    let title_id = match medium.title {
        Some(title) => Some(text::store::insert(&mut *db, title).await?),
        None => None,
    };
    let id = sqlx::query_scalar!(
        r#"
        INSERT INTO media (id, release_id, position, title_id, format) OVERRIDING SYSTEM VALUE
        VALUES (coalesce($5, nextval(pg_get_serial_sequence('media', 'id'))), $1, $2, $3, $4)
        RETURNING id
        "#,
        release_id,
        medium.position,
        title_id as Option<TextId>,
        medium.format.unwrap_or_default() as Format,
        history::restore::medium_id(i32::from(medium.position)),
    )
    .fetch_one(&mut *db)
    .await?;
    store_disc_ids(db, id, &medium.disc_ids).await?;
    // Every physical Copy of the Release has a Disc of every Medium, this
    // one too.
    copies::add_discs(db, release_id, id).await?;
    Ok(id)
}

async fn update_medium(
    db: &mut PgConnection,
    id: i64,
    title_id: Option<TextId>,
    medium: &CheckedMedium<'_>,
) -> Result<(), ApiError> {
    let title_id = store_optional_text(db, title_id, medium.title).await?;
    sqlx::query!(
        "UPDATE media SET position = $2, title_id = $3, format = coalesce($4, format) WHERE id = $1",
        id,
        medium.position,
        title_id as Option<TextId>,
        medium.format as Option<Format>,
    )
    .execute(&mut *db)
    .await?;
    store_disc_ids(db, id, &medium.disc_ids).await?;
    Ok(())
}

/// Make `disc_ids` the Medium's disc IDs.
async fn store_disc_ids(
    db: &mut PgConnection,
    medium_id: i64,
    disc_ids: &[String],
) -> sqlx::Result<()> {
    sqlx::query!(
        "DELETE FROM medium_disc_ids WHERE medium_id = $1 AND disc_id <> ALL ($2)",
        medium_id,
        disc_ids,
    )
    .execute(&mut *db)
    .await?;
    sqlx::query!(
        r#"
        INSERT INTO medium_disc_ids (medium_id, disc_id)
        SELECT $1, disc_id FROM unnest($2::text[]) AS disc_id
        ON CONFLICT DO NOTHING
        "#,
        medium_id,
        disc_ids,
    )
    .execute(&mut *db)
    .await?;
    Ok(())
}

async fn insert_track(
    db: &mut PgConnection,
    medium_id: i64,
    track: &CheckedTrack<'_>,
) -> Result<(), ApiError> {
    let musicbrainz = track.musicbrainz.unwrap_or_default();
    let title_id = text::store::insert(&mut *db, track.title).await?;
    let credit_id = match track.artist_credit {
        Some(credit) => Some(
            artist_credits::insert(db, credit)
                .await
                .map_err(|error| at(&track.location, error))?,
        ),
        None => None,
    };
    sqlx::query!(
        r#"
        INSERT INTO tracks (id, medium_id, position, number, title_id, artist_credit_id,
                            length_ms, musicbrainz_recording_id, musicbrainz_track_id, isrcs)
        OVERRIDING SYSTEM VALUE
        VALUES (coalesce($9, nextval(pg_get_serial_sequence('tracks', 'id'))),
                $1, $2, $3, $4, $5, $6, $7, $8, $10)
        "#,
        medium_id,
        track.position,
        track.number,
        title_id as TextId,
        credit_id as Option<ArtistCreditId>,
        track.length_ms,
        musicbrainz.recording_id,
        musicbrainz.track_id,
        history::restore::track_id(medium_id, i32::from(track.position)),
        &track.isrcs.clone().unwrap_or_default(),
    )
    .execute(&mut *db)
    .await?;
    Ok(())
}

/// Store `track` over the Track `id`, whose title and credit are `owned`.
/// `musicbrainz` sets its MusicBrainz IDs; `None` keeps them.
async fn update_track(
    db: &mut PgConnection,
    id: i64,
    medium_id: i64,
    (title_id, credit_id): (TextId, Option<ArtistCreditId>),
    musicbrainz: Option<TrackMusicBrainzIds>,
    track: &CheckedTrack<'_>,
) -> Result<(), ApiError> {
    text::store::replace(db, title_id, track.title).await?;
    let credit_id = match (credit_id, track.artist_credit) {
        (Some(id), Some(credit)) => {
            artist_credits::replace(db, id, credit)
                .await
                .map_err(|error| at(&track.location, error))?;
            Some(id)
        }
        (None, Some(credit)) => Some(
            artist_credits::insert(db, credit)
                .await
                .map_err(|error| at(&track.location, error))?,
        ),
        // Unset, the row's trigger deletes the old credit.
        (_, None) => None,
    };
    sqlx::query!(
        r#"
        UPDATE tracks
        SET medium_id = $2, position = $3, number = $4, artist_credit_id = $5, length_ms = $6,
            musicbrainz_recording_id = CASE WHEN $7 THEN $8::uuid
                                            ELSE musicbrainz_recording_id END,
            musicbrainz_track_id = CASE WHEN $7 THEN $9::uuid ELSE musicbrainz_track_id END,
            isrcs = coalesce($10, isrcs)
        WHERE id = $1
        "#,
        id,
        medium_id,
        track.position,
        track.number,
        credit_id as Option<ArtistCreditId>,
        track.length_ms,
        musicbrainz.is_some(),
        musicbrainz.and_then(|ids| ids.recording_id),
        musicbrainz.and_then(|ids| ids.track_id),
        track.isrcs.as_deref() as Option<&[String]>,
    )
    .execute(&mut *db)
    .await?;
    Ok(())
}

/// The id of an optional text field once it holds `text`: the old one
/// replaced in place, a new one, or `None`, leaving the owner's trigger to
/// delete the old one once the owner's row no longer references it.
async fn store_optional_text(
    db: &mut PgConnection,
    old: Option<TextId>,
    text: Option<&Text>,
) -> sqlx::Result<Option<TextId>> {
    match (old, text) {
        (Some(id), Some(text)) => {
            text::store::replace(db, id, text).await?;
            Ok(Some(id))
        }
        (None, Some(text)) => Ok(Some(text::store::insert(db, text).await?)),
        (_, None) => Ok(None),
    }
}

/// `Conflict` for a violation of a unique external ID, otherwise the error
/// as it is.
fn external_id_taken(error: sqlx::Error, input: &ReleaseInput) -> ApiError {
    let constraint = match &error {
        sqlx::Error::Database(db) => db.constraint(),
        _ => None,
    };
    match (constraint, input.musicbrainz_id, input.discogs_id) {
        (Some("releases_musicbrainz_id"), Some(id), _) => ApiError::Conflict(format!(
            "another Release has the MusicBrainz release ID {id}"
        )),
        (Some("releases_discogs_id"), _, Some(id)) => {
            ApiError::Conflict(format!("another Release has the Discogs release ID {id}"))
        }
        _ => error.into(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn dates_keep_their_precision_and_are_real() {
        for good in ["1999", "1999-03", "1999-03-10", "2024-02-29", "0001"] {
            assert_eq!(PartialDate::parse(good).unwrap().as_str(), good);
        }
        assert_eq!(PartialDate::parse(" 1999 ").unwrap().as_str(), "1999");
        for bad in [
            "",
            "99",
            "1999-3",
            "1999-03-1",
            "1999/03",
            "1999-13",
            "1999-00",
            "2023-02-29",
            "1999-04-31",
            "0000",
            "1999-03-10-01",
            "１９９９",
            "+999",
        ] {
            assert!(PartialDate::parse(bad).is_err(), "{bad:?}");
        }
        let error = serde_json::from_value::<PartialDate>(json!("1999-02-30")).unwrap_err();
        assert!(error.to_string().contains("no day 30"), "{error}");
    }

    #[test]
    fn positions_are_one_to_n_each_once() {
        assert_eq!(
            check_positions(&[2, 1, 3], "Media", "the Release").unwrap(),
            [2, 1, 3]
        );
        assert!(
            check_positions(&[], "Media", "the Release")
                .unwrap()
                .is_empty()
        );
        for bad in [&[0][..], &[1, 3], &[1, 1], &[2], &[-1, 1]] {
            assert!(
                check_positions(bad, "Media", "the Release").is_err(),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn disc_ids_have_musicbrainz_shape() {
        assert!(is_disc_id("lwHl8fGzJyLXQR33ug60E8jhf4k-"));
        assert!(is_disc_id("Wn8eRBtfLDfM0qjYPdxrz.Zjs_U-"));
        for bad in [
            "lwHl8fGzJyLXQR33ug60E8jhf4k",
            "lwHl8fGzJyLXQR33ug60E8jhf4kk",
            "lwHl8fGzJyLXQR33ug60E8jh+4k-",
            "lwHl8fGzJyLXQR33ug60E8jhéf-",
        ] {
            assert!(!is_disc_id(bad), "{bad:?}");
        }
    }

    #[test]
    fn plain_fields_are_trimmed_and_checked() {
        assert_eq!(
            plain(Some("  Epic "), "label", 10, false).unwrap().unwrap(),
            "Epic"
        );
        assert_eq!(plain(Some("   "), "label", 10, false).unwrap(), None);
        assert_eq!(plain(None, "label", 10, false).unwrap(), None);
        assert!(plain(Some("a\tb"), "label", 10, false).is_err());
        assert!(plain(Some("a\nb"), "notes", 10, true).is_ok());
        assert!(plain(Some("a\u{7}b"), "notes", 10, true).is_err());
        assert!(plain(Some("12345678901"), "label", 10, false).is_err());
    }
}
