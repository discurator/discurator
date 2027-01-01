//! Copies, the physical copies of Releases that Users own, and their Discs.
//!
//! A Copy is a copy of exactly one Release, in exactly one Collection. Its
//! Release never changes (to correct one, delete the Copy and add another),
//! but it can move to another Collection. A Collection may hold several
//! Copies of the same Release, and Copies of one Release may be in several
//! Collections.
//!
//! A Copy has one Disc per Medium of its Release, created with it. A Disc
//! has no position of its own: it is the Medium's, so it follows the
//! Release's edits. When an edit of the Release adds a Medium, every Copy
//! gets an ungraded Disc of it ([`add_discs`]); an edit that removes a
//! Medium that Discs copy is refused with `Conflict`
//! ([`check_media_removable`]), because a Disc carries its condition (and,
//! later, its Rips), which mustn't vanish with an edit of the tracklist.
//! Deleting a Release with Copies is likewise a `Conflict`.
//!
//! The sleeve's condition and type are the Copy's; each Disc has its own
//! media condition, and the Copy's media condition is its worst Disc's
//! ([`Condition::worst`]), or not graded while any Disc isn't, so a Copy
//! still to grade stands out. Whether a Copy has been ripped comes from its
//! Discs' Rips ([`crate::rips`]): each Disc's `rip_state` is its best Rip's,
//! and the Copy's its worst Disc's. A Copy with Rips can't be deleted until
//! they are.
//!
//! A Disc can be **missing** (#506): the Copy's bonus DVD is lost, a box
//! set is short a disc. It stays a Disc of the Copy, so there is still one
//! per Medium, but it has no condition and can't be graded, and the Copy's
//! media condition and rip state are the other Discs' ([`present`]): a Copy
//! whose other Discs are graded is graded, and one whose Discs are all
//! missing isn't.
//!
//! A Copy is kept in at most one [Location](crate::locations), which may
//! hold Copies from any Collection.
//!
//! Access goes through [`crate::access`], with the owner of the Copy's
//! Collection.
//!
//! Every write locks the Release before the Copy, because an edit of the
//! Release that adds a Medium holds the Release and then reaches every
//! Copy through the Discs' foreign key ([`lock_release_of`]). An edit
//! locks the Copy `FOR NO KEY UPDATE`, so the foreign-key checks of rows
//! that reference it, which take `FOR KEY SHARE`, never wait for it; only
//! a delete takes `FOR UPDATE`.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool};
use utoipa::ToSchema;

use crate::{
    access::{self, Access, Action},
    auth::User,
    collections,
    condition::{Condition, SleeveCondition},
    discogs::{
        folders,
        push::{self, DiscogsPush},
    },
    error::ApiError,
    formats::Format,
    history, locations,
    packaging::{self, Part},
    releases::{self, FIELD_MAX_CHARS, NOTES_MAX_CHARS, ReleaseSummary},
    revision::Expected,
    rips::{DbVerdict, RipState, RipStateCounts},
};

/// The foreign key from a Copy to its Release.
pub(crate) const COPIES_RELEASE_FKEY: &str = "copies_release_id_fkey";

/// The foreign key from a Disc to the Medium it copies.
pub(crate) const DISCS_MEDIUM_FKEY: &str = "discs_medium";

/// Whether a Copy is a physical item or files (ADR 0009). It never changes.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, ToSchema, sqlx::Type,
)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "copy_kind", rename_all = "snake_case")]
pub enum CopyKind {
    /// A physical item, with a Disc of each of the Release's Media.
    #[default]
    Physical,
    /// Files: a download, a rip of somebody else's disc, a purchase. It has
    /// no Discs, no sleeve and no Discogs folder, and is never sent to
    /// Discogs.
    Digital,
}

impl CopyKind {
    /// Its name, for people.
    pub fn name(self) -> &'static str {
        match self {
            Self::Physical => "physical",
            Self::Digital => "Digital",
        }
    }
}

/// One thing somebody owns of a Release: a physical item, or a Digital
/// Copy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Copy {
    pub id: i64,
    /// Physical or Digital. It never changes.
    pub kind: CopyKind,
    /// The Collection it is in.
    pub collection_id: i64,
    /// The Location it is kept in; `null` when nobody has said.
    pub location_id: Option<i64>,
    /// The Release it is a copy of.
    pub release: ReleaseSummary,
    /// `null` when not graded.
    pub sleeve_condition: Option<SleeveCondition>,
    /// Such as "Jewel case" or "Digipak".
    #[schema(example = "Jewel case")]
    pub sleeve_type: Option<String>,
    /// While it has no Sleeve type, the one its Release's Packaging
    /// suggests (#866): its Collection's Discogs account's Sleeve Type
    /// option for it, or the packaging's name. `null` when it has one, or
    /// nothing is suggested. Never set by itself: a form offers it.
    #[schema(example = "CD: Digipak")]
    pub suggested_sleeve_type: Option<String>,
    /// Which of the parts its Release comes with (`release.comes_with`)
    /// it hasn't got (#864): empty while it has them all.
    #[schema(example = json!(["obi"]))]
    pub missing_parts: Vec<Part>,
    pub notes: Option<String>,
    /// The Discogs collection folder it is filed in, by Discogs' id.
    #[schema(example = 1)]
    pub discogs_folder_id: Option<i64>,
    /// The Discogs collection item it is, by Discogs' id for it (the
    /// item's `instance_id`), when it came from its Collection's Discogs
    /// account. Set by accepting a suggested Copy; a `PUT` keeps it.
    #[schema(example = 123456789)]
    pub discogs_instance_id: Option<i64>,
    /// Its worst Disc's media condition; `null` (not graded) when any of
    /// its Discs isn't graded, or it has none. Missing Discs are left out.
    pub media_condition: Option<Condition>,
    /// Its worst CD Disc's rip state: `accurate` only when every CD Disc
    /// is, `not_ripped` while any has no Rip (or it has none). Missing Discs
    /// are left out. `null` for a Digital Copy, which has no rip state.
    pub rip_state: Option<RipState>,
    /// The Media libraries that have a Holding of its Release, by name;
    /// empty when none has. Each is named once, however many Holdings of
    /// the Release it has. A Holding counts from when the job that fills it
    /// is planned.
    pub media_libraries: Vec<HoldingLibrary>,
    /// One per Medium of the Release, in the Media's position order.
    pub discs: Vec<Disc>,
    /// How pushing it to its Collection's Discogs account goes: its update
    /// (the last one, kept when done), and the removals of its items that
    /// aren't done, such as the item in the account it moved from. Empty
    /// when nothing was ever pushed.
    pub discogs_pushes: Vec<DiscogsPush>,
    /// How many photos it has of its own (`/api/copies/{id}/photos`, #85).
    pub photo_count: i64,
    /// The mapped Location its Discogs folder comes from (#88): its own or
    /// one above it, when that mapping's folder is the one it has. `null`
    /// when no mapping applies, or its folder was set by hand.
    pub discogs_folder_location: Option<FolderLocation>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// How many times it has been saved: 1 when created, and one more with
    /// each change. Its `ETag` is this, quoted. Send that back as `If-Match`
    /// when replacing it, and the save is refused (412) if anyone changed it
    /// in between.
    #[schema(example = 3)]
    pub revision: i64,
}

/// A Location a Copy's Discogs folder comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct FolderLocation {
    pub id: i64,
    #[schema(example = "Shelf A")]
    pub name: String,
}

/// One physical disc, record or tape in a Copy, a copy of one Medium.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Disc {
    pub id: i64,
    /// The Medium it is a copy of.
    pub medium_id: i64,
    /// The Medium's position in the Release: a Disc has none of its own.
    pub position: i16,
    /// The Medium's Format: a Disc has none of its own. Only a CD can be
    /// ripped.
    pub format: Format,
    /// `null` when not graded, as a missing Disc always is.
    pub media_condition: Option<Condition>,
    /// The Copy hasn't got it (lost, say): it counts towards neither the
    /// Copy's media condition nor its rip state.
    pub missing: bool,
    /// Its best Rip's Verdict, or `not_ripped` without a Rip. Its Rips are
    /// `GET /api/copies/{id}/rips`.
    pub rip_state: RipState,
    /// Its matrix/runout, as read off it: one line per ring or side, as the
    /// User writes them (#865). With its SID codes, its Pressing details,
    /// which `GET /api/releases/{id}/pressings` compares with the Discogs
    /// release's identifiers.
    #[schema(example = "TOCP-65562 1 A1")]
    pub matrix: Option<String>,
    /// Its mastering SID code.
    #[schema(example = "IFPI L555")]
    pub mastering_sid: Option<String>,
    /// Its mould SID code.
    #[schema(example = "IFPI 45A1")]
    pub mould_sid: Option<String>,
}

/// The Discs a Copy has: those that aren't missing.
pub fn present(discs: &[Disc]) -> impl Iterator<Item = &Disc> {
    discs.iter().filter(|disc| !disc.missing)
}

/// A Media library that holds a Copy's Release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct HoldingLibrary {
    /// The Media library's id.
    pub id: i64,
    #[schema(example = "Music")]
    pub name: String,
}

/// A page of a Collection's or a Location's Copies, and how many it holds
/// in all.
#[derive(Debug, Serialize, ToSchema)]
pub struct CopyPage {
    pub copies: Vec<Copy>,
    /// How many Copies there are in all the pages.
    pub total: i64,
}

/// A Copy to add to a Collection.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({
    "collection_id": 1,
    "release_id": 1,
    "sleeve_condition": "VG+",
    "sleeve_type": "Jewel case",
    "discs": [{"medium_id": 1, "media_condition": "NM"}, {"medium_id": 2, "media_condition": "VG"}],
}))]
pub struct NewCopy {
    /// Left out, `physical`. A `digital` one takes no Discs, sleeve or
    /// Discogs folder.
    #[serde(default)]
    pub kind: CopyKind,
    /// The Collection to add it to.
    pub collection_id: i64,
    /// The Release it is a copy of. It never changes.
    pub release_id: i64,
    /// The Location it is kept in. Left out or `null`, none.
    #[serde(default)]
    pub location_id: Option<i64>,
    /// Left out or `null`, not graded.
    #[serde(default)]
    pub sleeve_condition: Option<SleeveCondition>,
    /// At most 200 characters. Left out, `null` or blank, none.
    #[serde(default)]
    pub sleeve_type: Option<String>,
    /// Which of the parts its Release comes with it hasn't got, each once.
    /// Left out, none: it has them all. A Digital Copy has none.
    #[serde(default)]
    pub missing_parts: Vec<Part>,
    /// At most 10,000 characters; may span lines.
    #[serde(default)]
    pub notes: Option<String>,
    /// A positive integer.
    #[serde(default)]
    pub discogs_folder_id: Option<i64>,
    /// The Discs' media conditions, by the Medium each copies. Every Medium
    /// of the Release gets a Disc; those left out here are not graded.
    #[serde(default)]
    pub discs: Vec<DiscInput>,
}

/// Everything about a Copy but its Release, to replace.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({
    "collection_id": 1,
    "sleeve_condition": "VG",
    "sleeve_type": "Jewel case",
    "notes": "Cracked hinge.",
    "discs": [{"medium_id": 1, "media_condition": "NM"}, {"medium_id": 2, "media_condition": "G+"}],
}))]
pub struct CopyInput {
    /// Its kind, which never changes: another is a 409. Left out, as it is.
    #[serde(default)]
    pub kind: Option<CopyKind>,
    /// The Collection it is in; another one moves it there.
    pub collection_id: i64,
    /// The Location it is kept in. Left out or `null`, none.
    #[serde(default)]
    pub location_id: Option<i64>,
    #[serde(default)]
    pub sleeve_condition: Option<SleeveCondition>,
    #[serde(default)]
    pub sleeve_type: Option<String>,
    /// Which of the parts its Release comes with it hasn't got. Left out,
    /// as they are, so a client that doesn't know them keeps them. A part
    /// the Release doesn't come with (any more) is kept but not shown, and
    /// comes back if the Release lists it again.
    #[serde(default)]
    pub missing_parts: Option<Vec<Part>>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub discogs_folder_id: Option<i64>,
    /// The Discs' media conditions, by the Medium each copies. Discs left
    /// out become ungraded, like any other field left out.
    #[serde(default)]
    pub discs: Vec<DiscInput>,
}

/// The media condition of the Disc that copies a Medium.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct DiscInput {
    /// One of the Release's Media.
    pub medium_id: i64,
    /// Left out or `null`, not graded. A missing Disc can't be.
    #[serde(default)]
    pub media_condition: Option<Condition>,
    /// The Copy hasn't got it. Left out, `false`.
    #[serde(default)]
    pub missing: bool,
    /// At most 2,000 characters, lines allowed. Left out, the Disc's own,
    /// so a client that doesn't know Pressing details keeps them (and a
    /// Disc left out of `discs` keeps its own too); `null` or blank, none.
    /// Likewise `mastering_sid` and `mould_sid`, at most 200 characters.
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<String>)]
    pub matrix: Option<Option<String>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<String>)]
    pub mastering_sid: Option<Option<String>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<String>)]
    pub mould_sid: Option<Option<String>>,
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

/// The longest matrix/runout, in characters.
pub const MATRIX_MAX_CHARS: usize = 2_000;

// --- Checking input ---

/// The plain fields of a Copy, once checked.
pub(crate) struct Fields {
    sleeve_condition: Option<SleeveCondition>,
    sleeve_type: Option<String>,
    notes: Option<String>,
    discogs_folder_id: Option<i64>,
}

/// Check a Copy's plain fields, as a `POST` or `PUT` does: `BadRequest`
/// saying which is wrong, or a Digital Copy given a sleeve, a Discogs
/// folder or Discs.
pub(crate) fn check(
    kind: CopyKind,
    sleeve_condition: Option<SleeveCondition>,
    sleeve_type: Option<&str>,
    notes: Option<&str>,
    discogs_folder_id: Option<i64>,
    discs_given: bool,
) -> Result<Fields, ApiError> {
    let sleeve_type = releases::plain(sleeve_type, "Sleeve type", FIELD_MAX_CHARS, false)?;
    if kind == CopyKind::Digital {
        let given: Vec<&str> = [
            (sleeve_condition.is_some(), "Sleeve Condition"),
            (sleeve_type.is_some(), "Sleeve type"),
            (discogs_folder_id.is_some(), "Discogs folder"),
            (discs_given, "Discs"),
        ]
        .into_iter()
        .filter_map(|(given, what)| given.then_some(what))
        .collect();
        if !given.is_empty() {
            return Err(ApiError::BadRequest(format!(
                "a Digital Copy has no {}",
                given.join(", ")
            )));
        }
    }
    let notes = releases::plain(notes, "notes", NOTES_MAX_CHARS, true)?;
    if discogs_folder_id.is_some_and(|id| id <= 0) {
        return Err(ApiError::BadRequest(
            "a Discogs folder id is a positive integer".to_owned(),
        ));
    }
    Ok(Fields {
        sleeve_condition,
        sleeve_type,
        notes,
        discogs_folder_id,
    })
}

/// `given` as a Copy of a Release that comes with `comes_with` keeps its
/// Missing parts (#864), each once and in order, with `kept` (what it had)
/// for the parts the Release doesn't come with now: they stay, unseen.
/// `BadRequest` for a part the Release doesn't come with, or any for a
/// Digital Copy.
fn missing_parts(
    kind: CopyKind,
    given: &[Part],
    comes_with: &[Part],
    kept: &[Part],
) -> Result<Vec<Part>, ApiError> {
    if kind == CopyKind::Digital && !given.is_empty() {
        return Err(ApiError::BadRequest(
            "a Digital Copy has no missing parts".to_owned(),
        ));
    }
    // One it had stays allowed: an undo or a client sending back what it
    // read keeps it.
    if let Some(part) = given
        .iter()
        .find(|part| !comes_with.contains(part) && !kept.contains(part))
    {
        return Err(ApiError::BadRequest(format!(
            "its Release doesn't come with {}, so the Copy can't be missing it",
            match part {
                Part::Obi => "an obi",
                Part::Slipcase => "a slipcase",
            }
        )));
    }
    let mut parts: Vec<Part> = given
        .iter()
        .chain(kept.iter().filter(|part| !comes_with.contains(part)))
        .copied()
        .collect();
    parts.sort();
    parts.dedup();
    Ok(parts)
}

/// What an input says of a Disc: its condition, whether it is missing, and
/// its Pressing details, each `None` when left out (kept as it is).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Given {
    condition: Option<Condition>,
    missing: bool,
    matrix: Option<Option<String>>,
    mastering_sid: Option<Option<String>>,
    mould_sid: Option<Option<String>>,
}

impl Given {
    fn has_pressing(&self) -> bool {
        self.matrix.is_some() || self.mastering_sid.is_some() || self.mould_sid.is_some()
    }
}

/// The conditions `discs` gives, by Medium, checked against the Release's
/// `media`.
fn disc_conditions(
    discs: &[DiscInput],
    media: &HashSet<i64>,
) -> Result<HashMap<i64, Given>, ApiError> {
    let mut conditions = HashMap::with_capacity(discs.len());
    for disc in discs {
        if !media.contains(&disc.medium_id) {
            return Err(ApiError::BadRequest(format!(
                "the Release has no Medium with the id {}",
                disc.medium_id
            )));
        }
        if disc.missing && disc.media_condition.is_some() {
            return Err(ApiError::BadRequest(format!(
                "the Disc of the Medium {} is missing, so it can't be graded",
                disc.medium_id
            )));
        }
        let at = |what: &str| format!("the Disc of the Medium {}'s {what}", disc.medium_id);
        let checked = |value: &Option<Option<String>>, what: &str, max: usize, lines: bool| {
            value
                .as_ref()
                .map(|value| releases::plain(value.as_deref(), &at(what), max, lines))
                .transpose()
        };
        let given = Given {
            condition: disc.media_condition,
            missing: disc.missing,
            matrix: checked(&disc.matrix, "matrix", MATRIX_MAX_CHARS, true)?,
            mastering_sid: checked(
                &disc.mastering_sid,
                "mastering SID code",
                FIELD_MAX_CHARS,
                false,
            )?,
            mould_sid: checked(&disc.mould_sid, "mould SID code", FIELD_MAX_CHARS, false)?,
        };
        if conditions.insert(disc.medium_id, given).is_some() {
            return Err(ApiError::BadRequest(format!(
                "two Discs copy the Medium {}",
                disc.medium_id
            )));
        }
    }
    Ok(conditions)
}

/// Each of the Collections `ids`' Discogs account's Sleeve Type options,
/// for those linked to one that has the field (#866).
pub async fn sleeve_type_options(
    db: &mut PgConnection,
    ids: &[i64],
) -> sqlx::Result<HashMap<i64, Vec<String>>> {
    Ok(sqlx::query!(
        r#"
        SELECT collection_id, options FROM discogs_fields
        WHERE collection_id = ANY ($1) AND lower(btrim(name)) = 'sleeve type'
        ORDER BY collection_id, position
        "#,
        ids,
    )
    .fetch_all(db)
    .await?
    .into_iter()
    .map(|row| (row.collection_id, row.options.unwrap_or_default()))
    .collect())
}

/// Store the Pressing details `given` gives the Copy `id`'s Discs: each
/// field given replaces the Disc's, and one left out stays (#865).
async fn store_pressings(
    db: &mut PgConnection,
    id: i64,
    given: &HashMap<i64, Given>,
) -> sqlx::Result<()> {
    for (medium_id, given) in given.iter().filter(|(_, given)| given.has_pressing()) {
        sqlx::query!(
            r#"
            UPDATE discs
            SET matrix = CASE WHEN $3 THEN $4 ELSE matrix END,
                mastering_sid = CASE WHEN $5 THEN $6 ELSE mastering_sid END,
                mould_sid = CASE WHEN $7 THEN $8 ELSE mould_sid END
            WHERE copy_id = $1 AND medium_id = $2
            "#,
            id,
            medium_id,
            given.matrix.is_some(),
            given.matrix.clone().flatten(),
            given.mastering_sid.is_some(),
            given.mastering_sid.clone().flatten(),
            given.mould_sid.is_some(),
            given.mould_sid.clone().flatten(),
        )
        .execute(&mut *db)
        .await?;
    }
    Ok(())
}

// --- Reading ---

struct CopyRow {
    id: i64,
    kind: CopyKind,
    collection_id: i64,
    location_id: Option<i64>,
    release_id: i64,
    sleeve_condition: Option<SleeveCondition>,
    sleeve_type: Option<String>,
    missing_parts: Vec<Part>,
    notes: Option<String>,
    discogs_folder_id: Option<i64>,
    discogs_instance_id: Option<i64>,
    photo_count: i64,
    folder_location_id: Option<i64>,
    folder_location_name: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    revision: i64,
}

struct DiscRow {
    id: i64,
    copy_id: i64,
    medium_id: i64,
    position: i16,
    format: Format,
    media_condition: Option<Condition>,
    missing: bool,
    best: Option<DbVerdict>,
    matrix: Option<String>,
    mastering_sid: Option<String>,
    mould_sid: Option<String>,
}

/// The Copies `ids` that exist, in the order given, in a fixed number of
/// queries however many there are.
pub(crate) async fn load_many(db: &mut PgConnection, ids: &[i64]) -> sqlx::Result<Vec<Copy>> {
    // Before the Copies: a push finishes after writing what it stores on
    // its Copy (an item's instance id), so a push read as done comes with
    // what it stored, even outside a transaction.
    let mut pushes_of: HashMap<i64, Vec<DiscogsPush>> = HashMap::new();
    for (copy_id, push) in push::for_copies(db, ids).await? {
        pushes_of.entry(copy_id).or_default().push(push);
    }
    let rows = sqlx::query_as!(
        CopyRow,
        r#"
        SELECT copies.id, copies.kind AS "kind: CopyKind", copies.collection_id,
               copies.location_id, copies.release_id,
               copies.sleeve_condition AS "sleeve_condition: SleeveCondition",
               copies.sleeve_type, copies.missing_parts AS "missing_parts: Vec<Part>",
               copies.notes, copies.discogs_folder_id,
               copies.discogs_instance_id,
               (SELECT count(*) FROM copy_images i WHERE i.copy_id = copies.id) AS "photo_count!",
               f.location_id AS "folder_location_id?", l.name AS "folder_location_name?",
               copies.created_at, copies.updated_at, copies.revision
        FROM copies
        LEFT JOIN LATERAL discogs_mapped_folder(copies.collection_id, copies.location_id) f
            ON f.folder_id = copies.discogs_folder_id
        LEFT JOIN locations l ON l.id = f.location_id
        WHERE copies.id = ANY ($1)
        "#,
        ids,
    )
    .fetch_all(&mut *db)
    .await?;
    let discs = sqlx::query_as!(
        DiscRow,
        r#"
        SELECT d.id, d.copy_id, d.medium_id, m.position, m.format AS "format: Format",
               d.media_condition AS "media_condition: Condition", d.missing,
               (SELECT min(r.verdict) FROM rips r WHERE r.disc_id = d.id)
                   AS "best?: DbVerdict",
               d.matrix, d.mastering_sid, d.mould_sid
        FROM discs d JOIN media m ON m.id = d.medium_id
        WHERE d.copy_id = ANY ($1)
        ORDER BY d.copy_id, m.position
        "#,
        ids,
    )
    .fetch_all(&mut *db)
    .await?;
    let release_ids: Vec<i64> = rows.iter().map(|row| row.release_id).collect();
    let collection_ids: Vec<i64> = rows.iter().map(|row| row.collection_id).collect();
    let sleeve_types = sleeve_type_options(db, &collection_ids).await?;
    let releases = releases::summaries(db, &release_ids).await?;
    let libraries_of = holding_libraries(db, &release_ids).await?;

    let mut discs_of: HashMap<i64, Vec<Disc>> = HashMap::new();
    for disc in discs {
        discs_of.entry(disc.copy_id).or_default().push(Disc {
            id: disc.id,
            medium_id: disc.medium_id,
            position: disc.position,
            format: disc.format,
            media_condition: disc.media_condition,
            missing: disc.missing,
            rip_state: RipState::of_disc(disc.best.map(Into::into)),
            matrix: disc.matrix,
            mastering_sid: disc.mastering_sid,
            mould_sid: disc.mould_sid,
        });
    }
    let mut copies: HashMap<i64, Copy> = HashMap::with_capacity(rows.len());
    for row in rows {
        let discs = discs_of.remove(&row.id).unwrap_or_default();
        let release = releases
            .get(&row.release_id)
            .cloned()
            .ok_or(sqlx::Error::RowNotFound)?;
        let suggested_sleeve_type = (row.kind == CopyKind::Physical && row.sleeve_type.is_none())
            .then(|| {
                packaging::sleeve_type(
                    release.packaging,
                    sleeve_types
                        .get(&row.collection_id)
                        .map_or(&[][..], Vec::as_slice),
                )
            })
            .flatten();
        // Only the parts its Release comes with now: the rest wait.
        let missing_parts = row
            .missing_parts
            .into_iter()
            .filter(|part| release.comes_with.contains(part))
            .collect();
        copies.insert(
            row.id,
            Copy {
                id: row.id,
                kind: row.kind,
                collection_id: row.collection_id,
                location_id: row.location_id,
                release,
                sleeve_condition: row.sleeve_condition,
                sleeve_type: row.sleeve_type,
                suggested_sleeve_type,
                missing_parts,
                notes: row.notes,
                discogs_folder_id: row.discogs_folder_id,
                discogs_instance_id: row.discogs_instance_id,
                media_condition: Condition::worst(present(&discs).map(|disc| disc.media_condition)),
                rip_state: (row.kind == CopyKind::Physical).then(|| {
                    RipState::of_copy(
                        present(&discs)
                            .filter(|disc| disc.format.rippable())
                            .map(|disc| disc.rip_state),
                    )
                }),
                media_libraries: libraries_of
                    .get(&row.release_id)
                    .cloned()
                    .unwrap_or_default(),
                discs,
                discogs_pushes: pushes_of.remove(&row.id).unwrap_or_default(),
                photo_count: row.photo_count,
                discogs_folder_location: row
                    .folder_location_id
                    .zip(row.folder_location_name)
                    .map(|(id, name)| FolderLocation { id, name }),
                created_at: row.created_at,
                updated_at: row.updated_at,
                revision: row.revision,
            },
        );
    }
    Ok(ids.iter().filter_map(|id| copies.remove(id)).collect())
}

/// The Media libraries holding each of the Releases `release_ids`, by name,
/// in one query. A Release no library holds has no entry. One that follows
/// another isn't named beside it: its files are the same again.
async fn holding_libraries(
    db: &mut PgConnection,
    release_ids: &[i64],
) -> sqlx::Result<HashMap<i64, Vec<HoldingLibrary>>> {
    let rows = sqlx::query!(
        r#"
        SELECT DISTINCT h.release_id AS "release_id!", l.id, l.name, lower(l.name) AS "key!"
        FROM ordinary_holdings h JOIN media_libraries l ON l.id = h.media_library_id
        WHERE h.release_id = ANY ($1)
        ORDER BY h.release_id, lower(l.name), l.id
        "#,
        release_ids,
    )
    .fetch_all(db)
    .await?;
    let mut libraries: HashMap<i64, Vec<HoldingLibrary>> = HashMap::new();
    for row in rows {
        libraries
            .entry(row.release_id)
            .or_default()
            .push(HoldingLibrary {
                id: row.id,
                name: row.name,
            });
    }
    Ok(libraries)
}

async fn load(db: &mut PgConnection, id: i64) -> sqlx::Result<Option<Copy>> {
    Ok(load_many(db, &[id]).await?.pop())
}

/// The Copy `id`. `NotFound` if there is none, `Forbidden` if `user` may
/// not see its Collection.
pub async fn get(db: &PgPool, user: &User, id: i64) -> Result<Copy, ApiError> {
    let mut conn = db.acquire().await?;
    let copy = load(&mut conn, id).await?.ok_or(ApiError::NotFound)?;
    let level = collections::access(&mut conn, user, copy.collection_id, false)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    access::require(level, Action::View)?;
    Ok(copy)
}

/// Every Copy of the Release `release_id` that `user` may see, in any
/// Collection, by when they were added. `None` if there is no such
/// Release.
pub async fn list_of_release(
    db: &PgPool,
    user: &User,
    release_id: i64,
) -> sqlx::Result<Option<Vec<Copy>>> {
    let mut conn = db.acquire().await?;
    let exists = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM releases WHERE id = $1) AS "exists!""#,
        release_id,
    )
    .fetch_one(&mut *conn)
    .await?;
    if !exists {
        return Ok(None);
    }
    let rows = sqlx::query!(
        r#"
        SELECT c.id FROM copies c
        WHERE c.release_id = $1 AND access_to_collection(c.collection_id, $2, $3) >= 'view'
        ORDER BY c.id
        "#,
        release_id,
        user.id,
        user.is_admin,
    )
    .fetch_all(&mut *conn)
    .await?;
    let ids: Vec<i64> = rows.into_iter().map(|row| row.id).collect();
    Ok(Some(load_many(&mut conn, &ids).await?))
}

/// How many Copies some Collections hold, for the summary line above a
/// listing: in all, without a Location and not graded, with the genres and
/// the years of their Releases, which a client offers as filters.
#[derive(Debug, Serialize, ToSchema)]
pub struct CopySummary {
    /// How many Copies.
    pub total: i64,
    /// How many of them are Digital (`kind=digital`).
    pub digital: i64,
    /// How many aren't kept in a Location (`has_location=false`).
    pub without_location: i64,
    /// How many physical ones have a media condition that isn't graded,
    /// because a Disc isn't (`media_graded=false`).
    pub not_graded: i64,
    /// How many physical ones are in each rip state (`rip_state=`).
    pub rip_states: RipStateCounts,
    /// Their Releases' genres, ignoring case, the most Copies first.
    pub genres: Vec<GenreCount>,
    /// The earliest year a Release of theirs came out; `null` when none
    /// has a date.
    pub year_min: Option<i32>,
    /// The latest year a Release of theirs came out.
    pub year_max: Option<i32>,
}

/// A genre, and how many of a summary's Copies (or Releases, in a Release
/// summary) are in it.
#[derive(Debug, Serialize, ToSchema)]
pub struct GenreCount {
    /// As one of its Releases spells it.
    #[schema(example = "Rock")]
    pub genre: String,
    pub count: i64,
}

/// The summary of the Copies in the Collections `asked` (every one `user`
/// may see, when empty). A Collection they may not see, or that doesn't
/// exist, holds nothing, as in the list. With `locations`, only those kept
/// in one of them or in a Location under it, also as in the list.
pub async fn summary(
    db: &PgPool,
    user: &User,
    asked: &[i64],
    locations: &[i64],
) -> sqlx::Result<CopySummary> {
    let mut conn = db.acquire().await?;
    let mut collections = collections::visible(&mut conn, user).await?;
    if !asked.is_empty() {
        collections.retain(|id| asked.contains(id));
    }
    // One snapshot, so the counts and the genres agree.
    let mut tx = sqlx::Acquire::begin(&mut *conn).await?;
    // `None` for every Copy, with a Location or without.
    let located: Option<Vec<i64>> = if locations.is_empty() {
        None
    } else {
        Some(
            sqlx::query_scalar!(
                r#"
                WITH RECURSIVE located (id) AS (
                    SELECT id FROM locations WHERE id = ANY ($1)
                    UNION
                    SELECT l.id FROM locations l JOIN located s ON l.parent_id = s.id
                )
                SELECT id AS "id!" FROM located
                "#,
                locations,
            )
            .fetch_all(&mut *tx)
            .await?,
        )
    };
    // The media condition and the rip state as the list derives them
    // (`listing.rs`): not graded while any Disc isn't, or when there are
    // none; the worst Disc's best Rip, not ripped while any Disc has none,
    // or when there are none. Missing Discs are left out.
    let counts = sqlx::query!(
        r#"
        SELECT count(*) AS "total!",
               count(*) FILTER (WHERE c.kind = 'digital') AS "digital!",
               count(*) FILTER (WHERE c.location_id IS NULL) AS "without_location!",
               count(*) FILTER (WHERE c.kind = 'physical' AND mc.worst IS NULL)
                   AS "not_graded!",
               count(*) FILTER (WHERE rs.state = 'accurate') AS "accurate!",
               count(*) FILTER (WHERE rs.state = 'secure') AS "secure!",
               count(*) FILTER (WHERE rs.state = 'suspect') AS "suspect!",
               count(*) FILTER (WHERE c.kind = 'physical'
                                  AND coalesce(rs.state, 'not_ripped') = 'not_ripped')
                   AS "not_ripped!",
               min(substr(r.date, 1, 4)::int) AS year_min,
               max(substr(r.date, 1, 4)::int) AS year_max
        FROM copies c JOIN releases r ON r.id = c.release_id
        LEFT JOIN LATERAL (SELECT CASE WHEN count(*) = count(d.media_condition)
                           THEN min(d.media_condition) END AS worst
                           FROM discs d WHERE d.copy_id = c.id AND NOT d.missing) mc ON true
        LEFT JOIN (SELECT d.copy_id, CASE WHEN count(*) = count(b.best)
                          THEN max(b.best)::text ELSE 'not_ripped' END AS state
                   FROM discs d JOIN media m ON m.id = d.medium_id AND m.format = 'cd'
                   LEFT JOIN (
                       SELECT disc_id, min(verdict) AS best FROM rips GROUP BY disc_id) b
                   ON b.disc_id = d.id WHERE NOT d.missing GROUP BY d.copy_id) rs
            ON rs.copy_id = c.id
        WHERE c.collection_id = ANY ($1)
          AND ($2::bigint[] IS NULL OR c.location_id = ANY ($2))
        "#,
        &collections,
        located.as_deref(),
    )
    .fetch_one(&mut *tx)
    .await?;
    let genres = sqlx::query_as!(
        GenreCount,
        r#"
        SELECT min(g) AS "genre!", count(*) AS "count!"
        FROM copies c JOIN releases r ON r.id = c.release_id, unnest(r.genres) AS g
        WHERE c.collection_id = ANY ($1)
          AND ($2::bigint[] IS NULL OR c.location_id = ANY ($2))
        GROUP BY lower(g)
        ORDER BY count(*) DESC, lower(g)
        "#,
        &collections,
        located.as_deref(),
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(CopySummary {
        total: counts.total,
        digital: counts.digital,
        without_location: counts.without_location,
        not_graded: counts.not_graded,
        rip_states: RipStateCounts {
            accurate: counts.accurate,
            secure: counts.secure,
            suspect: counts.suspect,
            not_ripped: counts.not_ripped,
        },
        genres,
        year_min: counts.year_min,
        year_max: counts.year_max,
    })
}

// --- Writing ---

/// The Collection `id`'s owner, locked against its deletion, if `user` may
/// add Copies to it. `BadRequest` if there is no such Collection.
async fn writable_collection(db: &mut PgConnection, user: &User, id: i64) -> Result<(), ApiError> {
    let level = collections::access(db, user, id, true)
        .await?
        .filter(|level| access::permits(*level, Action::View))
        .ok_or_else(|| ApiError::BadRequest(format!("there is no Collection with the id {id}")))?;
    access::require(level, Action::Edit)
}

/// Lock the Release of the Copy `id` `FOR SHARE` until the transaction
/// ends, and answer its id; `None` if there is no such Copy. Every write of
/// an existing Copy takes it before the Copy, as [`create`] does before
/// adding one: an edit of the Release locks the Release first and then,
/// adding a Medium, the Copies' rows (by the Discs' foreign key), so taking
/// them the other way round would deadlock with it. A Copy's Release never
/// changes, so it can be looked up before the Copy is locked.
pub(crate) async fn lock_release_of(db: &mut PgConnection, id: i64) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar!(
        "SELECT id FROM releases WHERE id = (SELECT release_id FROM copies WHERE id = $1) \
         FOR SHARE",
        id
    )
    .fetch_optional(db)
    .await
}

/// The ids of the Release `release_id`'s Media.
async fn media_of(db: &mut PgConnection, release_id: i64) -> sqlx::Result<HashSet<i64>> {
    Ok(
        sqlx::query_scalar!("SELECT id FROM media WHERE release_id = $1", release_id)
            .fetch_all(db)
            .await?
            .into_iter()
            .collect(),
    )
}

/// Add a Copy, with a Disc of every Medium of its Release, in one
/// transaction. `BadRequest` for invalid input, a Collection or Release
/// that doesn't exist, or a Disc of a Medium that isn't the Release's.
pub async fn create(db: &PgPool, user: &User, input: &NewCopy) -> Result<Copy, ApiError> {
    let mut tx = db.begin().await?;
    // A Copy being restored (#542) is its Discogs item again, if its
    // deletion left the item there and it is in the same Collection.
    let instance = match history::restore::id(history::Kind::Copy) {
        Some(id) => {
            sqlx::query_scalar!(
                "DELETE FROM deleted_copy_items WHERE copy_id = $1 AND collection_id = $2
                 RETURNING instance_id",
                id,
                input.collection_id
            )
            .fetch_optional(&mut *tx)
            .await?
        }
        None => None,
    };
    let copy = create_in(&mut tx, user, input, instance).await?;
    tx.commit().await?;
    Ok(copy)
}

/// The unique index on Copies' Discogs collection items.
pub(crate) const COPIES_DISCOGS_INSTANCE: &str = "copies_discogs_instance_id";

/// [`create`] inside the caller's transaction, as the Discogs collection
/// item `discogs_instance_id` if given. It locks the Collection, the
/// Release and the Location, in that order, which the caller may have
/// locked already. A Copy that already is the item fails on
/// [`COPIES_DISCOGS_INSTANCE`].
pub(crate) async fn create_in(
    tx: &mut PgConnection,
    user: &User,
    input: &NewCopy,
    discogs_instance_id: Option<i64>,
) -> Result<Copy, ApiError> {
    let fields = check(
        input.kind,
        input.sleeve_condition,
        input.sleeve_type.as_deref(),
        input.notes.as_deref(),
        input.discogs_folder_id,
        !input.discs.is_empty(),
    )?;
    if input.kind == CopyKind::Digital && discogs_instance_id.is_some() {
        return Err(ApiError::BadRequest(
            "a Digital Copy can't be a Discogs item".to_owned(),
        ));
    }
    writable_collection(tx, user, input.collection_id).await?;
    // Locked, so an edit of the Release can't add or remove Media until the
    // Copy has its Discs.
    let comes_with = sqlx::query_scalar!(
        r#"SELECT comes_with AS "comes_with: Vec<Part>" FROM releases WHERE id = $1 FOR SHARE"#,
        input.release_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| {
        ApiError::BadRequest(format!(
            "there is no Release with the id {}",
            input.release_id
        ))
    })?;
    if let Some(location) = input.location_id {
        locations::require(tx, location).await?;
    }
    let missing = missing_parts(input.kind, &input.missing_parts, &comes_with, &[])?;
    let media = media_of(tx, input.release_id).await?;
    let conditions = disc_conditions(&input.discs, &media)?;
    // Its Location's Discogs folder, when a mapping applies (#88). A
    // Digital Copy has none: it never goes to Discogs.
    let mapped = match input.kind {
        CopyKind::Physical => {
            folders::folder_for(tx, input.collection_id, input.location_id).await?
        }
        CopyKind::Digital => None,
    };
    let folder = mapped.or(fields.discogs_folder_id);
    let id = sqlx::query_scalar!(
        r#"
        INSERT INTO copies (id, kind, collection_id, release_id, location_id, sleeve_condition,
                            sleeve_type, notes, discogs_folder_id, discogs_instance_id,
                            missing_parts)
        OVERRIDING SYSTEM VALUE
        VALUES (coalesce($10, nextval(pg_get_serial_sequence('copies', 'id'))),
                $1, $2, $3, $4, $5, $6, $7, $8, $9, $11)
        RETURNING id
        "#,
        input.kind as CopyKind,
        input.collection_id,
        input.release_id,
        input.location_id,
        fields.sleeve_condition as Option<SleeveCondition>,
        fields.sleeve_type,
        fields.notes,
        folder,
        discogs_instance_id,
        history::restore::id(history::Kind::Copy),
        &missing as &[Part],
    )
    .fetch_one(&mut *tx)
    .await?;
    // A physical Copy has a Disc of every Medium; a Digital one, none.
    if input.kind == CopyKind::Physical {
        let given: Vec<Given> = media
            .iter()
            .map(|medium| conditions.get(medium).cloned().unwrap_or_default())
            .collect();
        let medium_ids: Vec<i64> = media.iter().copied().collect();
        let condition_of: Vec<Option<Condition>> =
            given.iter().map(|given| given.condition).collect();
        let missing: Vec<bool> = given.iter().map(|given| given.missing).collect();
        sqlx::query!(
            r#"
            INSERT INTO discs (copy_id, release_id, medium_id, media_condition, missing)
            SELECT $1, $2, medium_id, media_condition, missing
            FROM unnest($3::bigint[], $4::condition[], $5::bool[])
                AS d (medium_id, media_condition, missing)
            "#,
            id,
            input.release_id,
            &medium_ids,
            &condition_of as &[Option<Condition>],
            &missing,
        )
        .execute(&mut *tx)
        .await?;
        store_pressings(tx, id, &conditions).await?;
    }
    // A Copy that is a Discogs item already (an accepted suggestion) has
    // Discogs' values, unless its Location gave it another folder; any
    // other goes to Discogs if it can.
    if discogs_instance_id.is_none() || folder != fields.discogs_folder_id {
        push::enqueue_update(tx, id).await?;
    }
    history::Tracker::of_created(history::Kind::Copy, &[id])
        .record(tx)
        .await?;
    Ok(load(tx, id).await?.ok_or(sqlx::Error::RowNotFound)?)
}

/// Replace everything about the Copy `id` but its Release, in one
/// transaction, moving it to `input.collection_id` if that is another
/// Collection, and push it to its Collection's Discogs account afterwards.
/// Moving a Copy that is a Discogs item moves the item
/// ([`push::prepare_move`]): `Conflict` unless `discogs_move` confirms
/// that. `NotFound` if there is no such Copy, `PreconditionFailed` when
/// `expected` doesn't hold; otherwise errors as for [`create`].
pub async fn replace(
    db: &PgPool,
    user: &User,
    id: i64,
    input: &CopyInput,
    discogs_move: bool,
    expected: Expected<'_>,
) -> Result<Copy, ApiError> {
    let mut tx = db.begin().await?;
    // The Discs are the Release's Media, which the Release's lock holds
    // still.
    let release_id = lock_release_of(&mut tx, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    // `NO KEY`: the foreign keys of rows that reference the Copy (Discs
    // being added, a Collection, Location or Release being deleted) wait
    // for nothing less than `FOR UPDATE`.
    let current = sqlx::query!(
        r#"
        SELECT kind AS "kind: CopyKind", collection_id, location_id, discogs_instance_id,
               sleeve_condition AS "sleeve_condition: SleeveCondition", sleeve_type, notes,
               discogs_folder_id, revision, missing_parts AS "missing_parts: Vec<Part>",
               (SELECT comes_with FROM releases r WHERE r.id = copies.release_id)
                   AS "comes_with!: Vec<Part>"
        FROM copies WHERE id = $1
        FOR NO KEY UPDATE
        "#,
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    let level = collections::access(&mut tx, user, current.collection_id, true)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    access::require(level, Action::Edit)?;
    expected.check("Copy", current.revision)?;
    let history = history::Tracker::of(&mut tx, history::Kind::Copy, &[id]).await?;
    if let Some(kind) = input.kind
        && kind != current.kind
    {
        return Err(ApiError::Conflict(format!(
            "the Copy is {}, and a Copy's kind never changes: delete it and add a {} one",
            current.kind.name(),
            kind.name()
        )));
    }
    let fields = check(
        current.kind,
        input.sleeve_condition,
        input.sleeve_type.as_deref(),
        input.notes.as_deref(),
        input.discogs_folder_id,
        !input.discs.is_empty(),
    )?;
    let mut moved = None;
    if input.collection_id != current.collection_id {
        writable_collection(&mut tx, user, input.collection_id).await?;
        if let Some(instance) = current.discogs_instance_id {
            moved = Some(
                push::prepare_move(
                    &mut tx,
                    id,
                    instance,
                    current.collection_id,
                    input.collection_id,
                    discogs_move,
                )
                .await?,
            );
        }
    }
    if let Some(location) = input.location_id
        && input.location_id != current.location_id
    {
        locations::require(&mut tx, location).await?;
    }
    let media = media_of(&mut tx, release_id).await?;
    let conditions = disc_conditions(&input.discs, &media)?;
    // A new Location (or Collection) takes its Discogs folder from a mapping
    // that applies (#88); otherwise the folder is as given, so one set by
    // hand stays until the Location changes.
    let relocated =
        input.location_id != current.location_id || input.collection_id != current.collection_id;
    let mut fields = fields;
    if relocated
        && current.kind == CopyKind::Physical
        && let Some(folder) =
            folders::folder_for(&mut tx, input.collection_id, input.location_id).await?
    {
        fields.discogs_folder_id = Some(folder);
    }
    // What Discogs is sent: a save that changes none of it (a new Location,
    // say) pushes nothing.
    // Discogs is sent the worst of the Discs the Copy has (#506).
    let worst_before = Condition::worst(
        sqlx::query_scalar!(
            r#"SELECT media_condition AS "media_condition: Condition" FROM discs
               WHERE copy_id = $1 AND NOT missing"#,
            id
        )
        .fetch_all(&mut *tx)
        .await?,
    );
    let worst_after = Condition::worst(
        media
            .iter()
            .map(|medium| conditions.get(medium).cloned().unwrap_or_default())
            .filter(|given| !given.missing)
            .map(|given| given.condition),
    );
    let pushed_changed = input.collection_id != current.collection_id
        || worst_before != worst_after
        || fields.sleeve_condition != current.sleeve_condition
        || fields.sleeve_type != current.sleeve_type
        || fields.notes != current.notes
        || fields.discogs_folder_id != current.discogs_folder_id;
    // Left out, as they are; given, with the parts its Release no longer
    // comes with kept.
    let missing = match &input.missing_parts {
        None => current.missing_parts.clone(),
        Some(given) => missing_parts(
            current.kind,
            given,
            &current.comes_with,
            &current.missing_parts,
        )?,
    };
    sqlx::query!(
        r#"
        UPDATE copies
        SET collection_id = $2, location_id = $3, sleeve_condition = $4, sleeve_type = $5,
            notes = $6, discogs_folder_id = $7, missing_parts = $8,
            updated_at = now(), revision = revision + 1
        WHERE id = $1
        "#,
        id,
        input.collection_id,
        input.location_id,
        fields.sleeve_condition as Option<SleeveCondition>,
        fields.sleeve_type,
        fields.notes,
        fields.discogs_folder_id,
        &missing as &[Part],
    )
    .execute(&mut *tx)
    .await?;
    let medium_ids: Vec<i64> = conditions.keys().copied().collect();
    let condition_of: Vec<Option<Condition>> = medium_ids
        .iter()
        .map(|medium| conditions[medium].condition)
        .collect();
    let missing: Vec<bool> = medium_ids
        .iter()
        .map(|medium| conditions[medium].missing)
        .collect();
    // A Disc left out is ungraded and not missing, like any field a `PUT`
    // leaves out.
    sqlx::query!(
        r#"
        UPDATE discs d SET media_condition = given.media_condition,
                           missing = coalesce(given.missing, false)
        FROM (SELECT m.id AS medium_id, g.media_condition, g.missing
              FROM media m
              LEFT JOIN unnest($2::bigint[], $3::condition[], $4::bool[])
                  AS g (medium_id, media_condition, missing)
                ON g.medium_id = m.id
              WHERE m.release_id = $5) AS given
        WHERE d.copy_id = $1 AND d.medium_id = given.medium_id
        "#,
        id,
        &medium_ids,
        &condition_of as &[Option<Condition>],
        &missing,
        release_id,
    )
    .execute(&mut *tx)
    .await?;
    store_pressings(&mut tx, id, &conditions).await?;
    if let Some(push::Move::Forget) = moved {
        sqlx::query!(
            "UPDATE copies SET discogs_instance_id = NULL WHERE id = $1",
            id
        )
        .execute(&mut *tx)
        .await?;
    }
    let update = if pushed_changed {
        push::enqueue_update(&mut tx, id).await?
    } else {
        None
    };
    if let (Some(push::Move::Remove(removal)), Some(update)) = (&moved, update) {
        push::wait_for(&mut tx, *removal, update).await?;
    }
    history.record(&mut tx).await?;
    let copy = load(&mut tx, id).await?.ok_or(sqlx::Error::RowNotFound)?;
    tx.commit().await?;
    Ok(copy)
}

/// What a deleted Copy was.
pub struct Deleted {
    pub id: i64,
    pub collection_id: i64,
    pub location_id: Option<i64>,
    pub release_id: i64,
    /// The removal of its Discogs item asked for, if one was.
    pub discogs_removal: Option<i64>,
}

/// Why a Copy wasn't deleted with the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CopyKeptReason {
    /// The User may see its Collection, but not change it.
    NoAccess,
    /// Its Discs have Rips, which are deleted first.
    HasRips,
    /// It is being pushed to Discogs right now.
    BeingPushed,
    /// Its Discogs item was to be removed too, and its Collection isn't
    /// linked to Discogs any more.
    NotLinked,
}

/// A Copy that deleting several left as it was.
#[derive(Debug, Serialize, ToSchema)]
pub struct KeptCopy {
    pub id: i64,
    pub collection_id: i64,
    pub release: ReleaseSummary,
    pub reason: CopyKeptReason,
    /// The reason in words, as deleting the Copy alone answers.
    #[schema(
        example = "the Copy's Discs have 2 Rips, which are kept as history: delete them first"
    )]
    pub message: String,
}

/// What deleting several Copies at once did, or with `dry_run` would do.
#[derive(Debug, Serialize, ToSchema)]
pub struct CopiesDeleted {
    /// The Copies deleted, in the order they were given.
    pub deleted: Vec<i64>,
    /// Those left as they were, and why, in the order they were given. An
    /// id with no Copy, or with one the User may not see, is in neither
    /// list.
    pub kept: Vec<KeptCopy>,
}

/// A Copy [`delete_in`] left, and why.
struct Kept {
    id: i64,
    collection_id: i64,
    release_id: i64,
    reason: CopyKeptReason,
    error: ApiError,
}

/// Delete the Copy `id` and its Discs, and its Discogs item too when
/// `remove_from_discogs` says so (otherwise nothing changes on Discogs).
/// `NotFound` if there is none, `Conflict` while any of its Discs has a
/// Rip, while it is being pushed to Discogs, or when its item is to be
/// removed and its Collection isn't linked.
pub async fn delete(
    db: &PgPool,
    user: &User,
    id: i64,
    remove_from_discogs: bool,
) -> Result<Deleted, ApiError> {
    let mut tx = db.begin().await?;
    let (mut deleted, mut kept) =
        delete_in(&mut tx, user, &[id], remove_from_discogs, false).await?;
    if let Some(kept) = kept.pop() {
        return Err(kept.error);
    }
    let deleted = deleted.pop().ok_or(ApiError::NotFound)?;
    tx.commit().await?;
    Ok(deleted)
}

/// Delete those of the Copies `ids` that [`delete`] would delete one by one,
/// in one transaction, and say which were left and why. With `dry_run`
/// nothing changes, and the answer is what it would do now.
pub async fn delete_many(
    db: &PgPool,
    user: &User,
    ids: &[i64],
    remove_from_discogs: bool,
    dry_run: bool,
) -> Result<(CopiesDeleted, Vec<Deleted>), ApiError> {
    let mut tx = db.begin().await?;
    let (deleted, kept) = delete_in(&mut tx, user, ids, remove_from_discogs, dry_run).await?;
    let release_ids: Vec<i64> = kept.iter().map(|copy| copy.release_id).collect();
    let releases = releases::summaries(&mut tx, &release_ids).await?;
    let kept = kept
        .into_iter()
        .map(|copy| {
            Ok(KeptCopy {
                id: copy.id,
                collection_id: copy.collection_id,
                release: releases
                    .get(&copy.release_id)
                    .cloned()
                    .ok_or(sqlx::Error::RowNotFound)?,
                reason: copy.reason,
                message: copy.error.to_string(),
            })
        })
        .collect::<Result<_, ApiError>>()?;
    let answer = CopiesDeleted {
        deleted: deleted.iter().map(|copy| copy.id).collect(),
        kept,
    };
    if dry_run {
        tx.rollback().await?;
        return Ok((answer, Vec::new()));
    }
    tx.commit().await?;
    Ok((answer, deleted))
}

/// Delete those of the Copies `ids` that can be, in the caller's
/// transaction, and answer them and those left. A `dry_run` stops before
/// anything goes, and is to be rolled back.
async fn delete_in(
    tx: &mut PgConnection,
    user: &User,
    ids: &[i64],
    remove_from_discogs: bool,
    dry_run: bool,
) -> Result<(Vec<Deleted>, Vec<Kept>), ApiError> {
    // The Releases first, so an edit of one can't be adding a Disc to a Copy
    // meanwhile (see `lock_release_of`), each table's rows in the order of
    // their ids.
    sqlx::query!(
        "SELECT id FROM releases WHERE id IN (SELECT release_id FROM copies WHERE id = ANY ($1)) \
         ORDER BY id FOR SHARE",
        ids
    )
    .fetch_all(&mut *tx)
    .await?;
    let mut found: HashMap<i64, _> = sqlx::query!(
        r#"
        SELECT c.id, c.collection_id, c.location_id, c.release_id, c.discogs_instance_id,
               access_to_collection(k.id, $2, $3) AS "access!: Access"
        FROM copies c JOIN collections k ON k.id = c.collection_id
        WHERE c.id = ANY ($1)
        ORDER BY c.id
        FOR UPDATE OF c
        "#,
        ids,
        user.id,
        user.is_admin,
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|copy| (copy.id, copy))
    .collect();
    let locked: Vec<i64> = found.keys().copied().collect();
    // Then their Discs, so a Rip being recorded is counted below, and one
    // that comes later finds no Disc.
    sqlx::query!(
        "SELECT id FROM discs WHERE copy_id = ANY ($1) ORDER BY id FOR UPDATE",
        &locked
    )
    .fetch_all(&mut *tx)
    .await?;
    let ripped: HashMap<i64, i64> = sqlx::query!(
        r#"
        SELECT d.copy_id, count(*) AS "rips!" FROM rips r JOIN discs d ON d.id = r.disc_id
        WHERE d.copy_id = ANY ($1)
        GROUP BY d.copy_id
        "#,
        &locked
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|row| (row.copy_id, row.rips))
    .collect();
    let being_pushed = push::being_pushed(&mut *tx, &locked).await?;

    let mut deleted = Vec::new();
    let mut kept = Vec::new();
    // Items that stay on Discogs: remembered, for undoing this (#542).
    let mut left_items = (Vec::new(), Vec::new(), Vec::new());
    for id in ids {
        // Taken out, so an id given twice counts once.
        let Some(copy) = found.remove(id) else {
            continue;
        };
        let mut keep = |reason, error| {
            kept.push(Kept {
                id: copy.id,
                collection_id: copy.collection_id,
                release_id: copy.release_id,
                reason,
                error,
            });
        };
        match access::require(copy.access, Action::Edit) {
            // As if there were none.
            Err(ApiError::NotFound) => continue,
            Err(error) => {
                keep(CopyKeptReason::NoAccess, error);
                continue;
            }
            Ok(()) => {}
        }
        if let Some(rips) = ripped.get(&copy.id) {
            keep(CopyKeptReason::HasRips, has_rips(*rips));
            continue;
        }
        if being_pushed.contains(&copy.id) {
            keep(
                CopyKeptReason::BeingPushed,
                ApiError::Conflict(
                    "the Copy is being pushed to Discogs right now: try again in a moment"
                        .to_owned(),
                ),
            );
            continue;
        }
        let mut discogs_removal = None;
        if let Some(instance) = copy.discogs_instance_id {
            if remove_from_discogs {
                match push::enqueue_removal(&mut *tx, copy.id, copy.collection_id, instance).await {
                    Ok(removal) => discogs_removal = removal,
                    Err(error @ ApiError::Conflict(_)) => {
                        keep(CopyKeptReason::NotLinked, error);
                        continue;
                    }
                    Err(error) => return Err(error),
                }
            }
            if discogs_removal.is_none() {
                left_items.0.push(copy.id);
                left_items.1.push(copy.collection_id);
                left_items.2.push(instance);
            }
        }
        deleted.push(Deleted {
            id: copy.id,
            collection_id: copy.collection_id,
            location_id: copy.location_id,
            release_id: copy.release_id,
            discogs_removal,
        });
    }
    if dry_run || deleted.is_empty() {
        return Ok((deleted, kept));
    }

    let going: Vec<i64> = deleted.iter().map(|copy| copy.id).collect();
    push::forget_updates(&mut *tx, &going).await?;
    sqlx::query!(
        "INSERT INTO deleted_copy_items (copy_id, collection_id, instance_id)
         SELECT * FROM unnest($1::bigint[], $2::bigint[], $3::bigint[])
         ON CONFLICT (copy_id) DO UPDATE SET instance_id = EXCLUDED.instance_id,
                                             collection_id = EXCLUDED.collection_id",
        &left_items.0,
        &left_items.1,
        &left_items.2,
    )
    .execute(&mut *tx)
    .await?;
    let history = history::Tracker::of(&mut *tx, history::Kind::Copy, &going).await?;
    sqlx::query!("DELETE FROM copies WHERE id = ANY ($1)", &going)
        .execute(&mut *tx)
        .await?;
    history.record(&mut *tx).await?;
    Ok((deleted, kept))
}

/// `Conflict` for deleting a Copy with `count` Rips.
fn has_rips(count: i64) -> ApiError {
    ApiError::Conflict(format!(
        "the Copy's Discs have {count} Rip{}, which are kept as history: delete them first",
        if count == 1 { "" } else { "s" }
    ))
}

// --- Following edits of Releases ---

/// Give every Copy of the Release `release_id` an ungraded Disc of its new
/// Medium `medium_id`. Called by [`releases`] inside the transaction that
/// adds the Medium.
pub(crate) async fn add_discs(
    db: &mut PgConnection,
    release_id: i64,
    medium_id: i64,
) -> sqlx::Result<()> {
    sqlx::query!(
        r#"
        INSERT INTO discs (copy_id, release_id, medium_id)
        SELECT id, release_id, $2 FROM copies WHERE release_id = $1 AND kind = 'physical'
        "#,
        release_id,
        medium_id,
    )
    .execute(db)
    .await?;
    Ok(())
}

/// `Conflict` if any Disc copies one of the Media `media`, which an edit of
/// their Release is about to remove, saying which Media and how many of
/// their Copies `user` may see ([`seen_of`]). Called by [`releases`] inside
/// that edit's transaction, which holds the Release's row lock, so no Copy
/// can be added meanwhile.
pub(crate) async fn check_media_removable(
    db: &mut PgConnection,
    user: &User,
    media: &[i64],
) -> Result<(), ApiError> {
    let copied = sqlx::query!(
        r#"
        SELECT m.position, count(*) AS "all!",
               count(*) FILTER (
                   WHERE access_to_collection(c.collection_id, $2, $3) >= 'view'
               ) AS "seen!"
        FROM discs d
        JOIN media m ON m.id = d.medium_id
        JOIN copies c ON c.id = d.copy_id
        WHERE d.medium_id = ANY ($1)
        GROUP BY m.id, m.position
        ORDER BY m.position
        "#,
        media,
        user.id,
        user.is_admin,
    )
    .fetch_all(db)
    .await?;
    if copied.is_empty() {
        return Ok(());
    }
    let which: Vec<String> = copied
        .iter()
        .map(|row| {
            format!(
                "Medium {} (in {})",
                row.position,
                seen_of(row.seen, row.all)
            )
        })
        .collect();
    let hidden = copied.iter().any(|row| row.seen < row.all);
    Err(ApiError::Conflict(format!(
        "Copies have Discs of Media this leaves out: {}; keep those Media, or {} first",
        which.join(", "),
        if hidden {
            "have those Copies deleted"
        } else {
            "delete those Copies"
        },
    )))
}

/// `all` Copies as a refusal names them to a User who may see `seen` of
/// them: those they see counted, and any others mentioned without a count,
/// so it never says how many Copies Collections hidden from them hold
/// (#422, #424).
pub(crate) fn seen_of(seen: i64, all: i64) -> String {
    let these = format!("{seen} Cop{}", if seen == 1 { "y" } else { "ies" });
    if seen == all {
        these
    } else if seen == 0 {
        "Copies in Collections you can't see".to_owned()
    } else {
        format!("{these} you can see, and others in Collections you can't")
    }
}

/// `Conflict` for a Medium deletion that a Disc refused, otherwise the error
/// as it is.
pub(crate) fn medium_copied(error: sqlx::Error) -> ApiError {
    match &error {
        sqlx::Error::Database(db) if db.constraint() == Some(DISCS_MEDIUM_FKEY) => {
            ApiError::Conflict(
                "Copies have Discs of Media this leaves out; keep those Media, or delete those \
                 Copies first"
                    .to_owned(),
            )
        }
        _ => error.into(),
    }
}
