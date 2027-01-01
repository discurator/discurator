//! Exporting the catalogue, as the old app could: `GET /api/export/json`
//! (Releases with their Media, Tracks, Variants, Copies and Discs, as the
//! API shows them) and `GET /api/export/csv` (one row per Disc, with its
//! Copy's and its Release's fields), each for every Collection the User may
//! see or only those asked for.
//!
//! Both are read in one snapshot, in a fixed number of queries however
//! large the catalogue is, and built in memory: a household's catalogue is
//! a few megabytes.

use std::collections::{BTreeSet, HashMap};

use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{Acquire, PgPool};
use utoipa::ToSchema;

use crate::{
    artist_credits::ArtistCredit,
    auth::User,
    collections::{self, Collection},
    condition::{Condition, SleeveCondition},
    copies::{self, Copy, CopyKind, Disc, HoldingLibrary},
    locations::{self, Location},
    releases::{self, Release},
    rips::RipState,
    text::{Text, display},
};

/// How many of the CSV's columns are a Disc's, from `disc_id` on.
const DISC_COLUMNS: usize = 10;

/// The catalogue, or the part of it in some Collections.
#[derive(Debug, Serialize, ToSchema)]
pub struct CatalogueExport {
    /// When it was read.
    pub exported_at: DateTime<Utc>,
    /// The version of the server that wrote it.
    #[schema(example = "1.0.0")]
    pub version: &'static str,
    /// The Collections exported: every one the User may see, or those asked
    /// for.
    pub collections: Vec<Collection>,
    /// Every Location, so that the Copies' `location_id`s have names.
    pub locations: Vec<Location>,
    /// Every Release when no Collection was asked for, or else those with a
    /// Copy in the Collections asked for; by id.
    pub releases: Vec<ExportedRelease>,
}

/// A Release, as `GET /api/releases/{id}` has it, with its Copies.
#[derive(Debug, Serialize, ToSchema)]
pub struct ExportedRelease {
    #[serde(flatten)]
    pub release: Release,
    /// Its Copies in the Collections exported, by id.
    pub copies: Vec<ExportedCopy>,
}

/// A Copy, as `GET /api/copies/{id}` has it but without its Release, which
/// it is inside, or its Discogs pushes, which are the state of a sync
/// rather than the catalogue.
#[derive(Debug, Serialize, ToSchema)]
pub struct ExportedCopy {
    pub id: i64,
    /// Physical or Digital.
    pub kind: CopyKind,
    /// The Collection it is in.
    pub collection_id: i64,
    /// The Location it is kept in; `null` when nobody has said.
    pub location_id: Option<i64>,
    /// `null` when not graded.
    pub sleeve_condition: Option<SleeveCondition>,
    pub sleeve_type: Option<String>,
    /// Which of the parts its Release comes with it hasn't got (#864).
    pub missing_parts: Vec<crate::packaging::Part>,
    pub notes: Option<String>,
    pub discogs_folder_id: Option<i64>,
    pub discogs_instance_id: Option<i64>,
    /// Its worst Disc's media condition; `null` (not graded) when any of
    /// its Discs isn't graded, or it has none.
    pub media_condition: Option<Condition>,
    /// `null` for a Digital Copy.
    pub rip_state: Option<RipState>,
    /// The Media libraries that have a Holding of its Release.
    pub media_libraries: Vec<HoldingLibrary>,
    /// One per Medium of the Release, in the Media's position order; none
    /// for a Digital Copy.
    pub discs: Vec<Disc>,
    /// Its own photos, first to last (#85). Their files aren't in the
    /// export: each is named by its `sha256`, as it is kept in the data
    /// directory's `images/`, which a backup holds.
    pub photos: Vec<ExportedPhoto>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// How many times it has been saved, as `GET /api/copies/{id}` says.
    pub revision: i64,
}

/// A photo of a Copy, as the export names it.
#[derive(Debug, Serialize, ToSchema)]
pub struct ExportedPhoto {
    pub position: i32,
    pub caption: Option<String>,
    /// The SHA-256 of its file, in hex.
    pub sha256: String,
    #[schema(example = "image/jpeg")]
    pub mime_type: String,
}

impl From<Copy> for ExportedCopy {
    fn from(copy: Copy) -> Self {
        Self {
            id: copy.id,
            kind: copy.kind,
            collection_id: copy.collection_id,
            location_id: copy.location_id,
            sleeve_condition: copy.sleeve_condition,
            sleeve_type: copy.sleeve_type,
            missing_parts: copy.missing_parts,
            notes: copy.notes,
            discogs_folder_id: copy.discogs_folder_id,
            discogs_instance_id: copy.discogs_instance_id,
            media_condition: copy.media_condition,
            rip_state: copy.rip_state,
            media_libraries: copy.media_libraries,
            discs: copy.discs,
            photos: Vec::new(),
            created_at: copy.created_at,
            updated_at: copy.updated_at,
            revision: copy.revision,
        }
    }
}

/// The catalogue in the Collections `asked` (every one `user` may see when
/// empty; one they may not see, or that doesn't exist, holds nothing).
pub async fn catalogue(db: &PgPool, user: &User, asked: &[i64]) -> sqlx::Result<CatalogueExport> {
    let mut collections = collections::list(db, user).await?;
    if !asked.is_empty() {
        collections.retain(|collection| asked.contains(&collection.id));
    }
    let locations = locations::tree(db, user).await?;
    let collection_ids: Vec<i64> = collections.iter().map(|collection| collection.id).collect();

    let mut conn = db.acquire().await?;
    let mut tx = conn.begin().await?;
    // One snapshot, so every Copy's Release and Discs are as they were
    // together.
    sqlx::query!("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let exported_at = Utc::now();
    let copy_ids: Vec<i64> = sqlx::query_scalar!(
        "SELECT id FROM copies WHERE collection_id = ANY ($1) ORDER BY id",
        &collection_ids,
    )
    .fetch_all(&mut *tx)
    .await?;
    let copies = copies::load_many(&mut tx, &copy_ids).await?;
    let mut photos_of: HashMap<i64, Vec<ExportedPhoto>> = HashMap::new();
    for photo in crate::copy_photos::of_copies(&mut tx, &copy_ids).await? {
        photos_of
            .entry(photo.copy_id)
            .or_default()
            .push(ExportedPhoto {
                position: photo.position,
                caption: photo.caption,
                sha256: photo.sha256,
                mime_type: photo.mime_type,
            });
    }
    let release_ids: Vec<i64> = if asked.is_empty() {
        sqlx::query_scalar!("SELECT id FROM releases ORDER BY id")
            .fetch_all(&mut *tx)
            .await?
    } else {
        copies
            .iter()
            .map(|copy| copy.release.id)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    };
    let releases = releases::load_many(&mut tx, &release_ids).await?;
    tx.commit().await?;

    let mut copies_of: HashMap<i64, Vec<ExportedCopy>> = HashMap::new();
    for copy in copies {
        let photos = photos_of.remove(&copy.id).unwrap_or_default();
        let release_id = copy.release.id;
        let mut exported = ExportedCopy::from(copy);
        exported.photos = photos;
        copies_of.entry(release_id).or_default().push(exported);
    }
    let releases = releases
        .into_iter()
        .map(|release| ExportedRelease {
            copies: copies_of.remove(&release.id).unwrap_or_default(),
            release,
        })
        .collect();
    Ok(CatalogueExport {
        exported_at,
        version: crate::VERSION,
        collections,
        locations,
        releases,
    })
}

/// `export` as CSV: a header, then one row per Disc, by Release, Copy and
/// position. Releases without Copies have no rows.
///
/// The Release's title and Artist credit come as their Original, as the
/// User is shown them (their display preferences), and in a column for each
/// Variant tag some exported title or credited name has (`title [ja-Latn]`).
/// A credit's Variant column reads each name in that Variant, or its
/// Original when it has none, and is empty when no name has one. Every
/// value is as the JSON has it, and lists (disc IDs, Media libraries) are
/// joined with `; `.
pub fn csv(export: &CatalogueExport) -> String {
    let tags = variant_tags(export);
    let collection_names: HashMap<i64, &str> = export
        .collections
        .iter()
        .map(|collection| (collection.id, collection.name.as_str()))
        .collect();
    let location_paths: HashMap<i64, String> = export
        .locations
        .iter()
        .map(|location| (location.id, location.path.join(" › ")))
        .collect();

    let mut header: Vec<String> = ["release_id", "title", "title_display"]
        .iter()
        .map(|name| (*name).to_owned())
        .collect();
    header.extend(tags.iter().map(|tag| format!("title [{tag}]")));
    header.extend(["artist".to_owned(), "artist_display".to_owned()]);
    header.extend(tags.iter().map(|tag| format!("artist [{tag}]")));
    header.extend(
        [
            "artist_sort",
            "date",
            "year",
            "label",
            "catalogue_number",
            "barcode",
            "country",
            "genre",
            "musicbrainz_id",
            "musicbrainz_release_group_id",
            "discogs_id",
            "release_notes",
            "copy_id",
            "copy_kind",
            "collection_id",
            "collection",
            "location_id",
            "location",
            "sleeve_type",
            "sleeve_condition",
            "copy_media_condition",
            "copy_rip_state",
            "copy_notes",
            "discogs_folder_id",
            "discogs_instance_id",
            "media_libraries",
            "copy_added",
            "disc_id",
            "disc_number",
            "disc_count",
            "medium_title",
            "medium_format",
            "medium_disc_ids",
            "track_count",
            "disc_media_condition",
            "disc_missing",
            "disc_rip_state",
            // Added in 1.6 (#871), at the end: scripts read the columns
            // by position.
            "labels",
            "genres",
            "packaging",
            "comes_with",
            "status",
            "original_date",
            "release_type",
            "missing_parts",
        ]
        .iter()
        .map(|name| (*name).to_owned()),
    );

    let mut out = String::new();
    write_row(&mut out, &header);
    for exported in &export.releases {
        let release = &exported.release;
        let mut fields: Vec<String> = vec![
            release.id.to_string(),
            release.title.original().to_owned(),
            displayed(&release.title),
        ];
        fields.extend(tags.iter().map(|tag| variant(&release.title, tag)));
        fields.push(release.artist_credit.original.clone());
        fields.push(display::resolve(|preferences| {
            release.artist_credit.resolve(preferences)
        }));
        fields.extend(
            tags.iter()
                .map(|tag| credit_variant(&release.artist_credit, tag)),
        );
        let date = release.date.as_ref().map(|date| date.as_str().to_owned());
        fields.extend([
            release
                .artist_credit
                .entries
                .iter()
                .map(|entry| entry.artist.sort_name.as_str())
                .collect::<Vec<_>>()
                .join("; "),
            date.clone().unwrap_or_default(),
            date.map(|date| date[..4].to_owned()).unwrap_or_default(),
            optional(&release.label),
            optional(&release.catalogue_number),
            optional(&release.barcode),
            optional(&release.country),
            optional(&release.genre),
            release
                .musicbrainz_id
                .map(|id| id.to_string())
                .unwrap_or_default(),
            release
                .musicbrainz_release_group_id
                .map(|id| id.to_string())
                .unwrap_or_default(),
            release
                .discogs_id
                .map(|id| id.to_string())
                .unwrap_or_default(),
            optional(&release.notes),
        ]);
        // Every Labels entry, `Label: CAT-1`, a side it lacks left out
        // (`Label`, `: CAT-1`).
        let labels = release
            .labels
            .iter()
            .map(|entry| match (&entry.label, &entry.catalogue_number) {
                (Some(label), Some(number)) => format!("{label}: {number}"),
                (Some(label), None) => label.clone(),
                (None, Some(number)) => format!(": {number}"),
                (None, None) => String::new(),
            })
            .collect::<Vec<_>>()
            .join("; ");
        let release_tail = [
            labels,
            release.genres.join("; "),
            release.packaging.as_ref().map(word).unwrap_or_default(),
            release
                .comes_with
                .iter()
                .map(word)
                .collect::<Vec<_>>()
                .join("; "),
            release.status.as_ref().map(word).unwrap_or_default(),
            release
                .original_date
                .as_ref()
                .map(|date| date.as_str().to_owned())
                .unwrap_or_default(),
            release.release_type.as_ref().map(word).unwrap_or_default(),
        ];
        for copy in &exported.copies {
            let copy_tail = copy
                .missing_parts
                .iter()
                .map(word)
                .collect::<Vec<_>>()
                .join("; ");
            let copy_fields = [
                copy.id.to_string(),
                word(&copy.kind),
                copy.collection_id.to_string(),
                collection_names
                    .get(&copy.collection_id)
                    .copied()
                    .unwrap_or_default()
                    .to_owned(),
                copy.location_id
                    .map(|id| id.to_string())
                    .unwrap_or_default(),
                copy.location_id
                    .and_then(|id| location_paths.get(&id).cloned())
                    .unwrap_or_default(),
                optional(&copy.sleeve_type),
                copy.sleeve_condition.as_ref().map(word).unwrap_or_default(),
                copy.media_condition.as_ref().map(word).unwrap_or_default(),
                copy.rip_state.as_ref().map(word).unwrap_or_default(),
                optional(&copy.notes),
                copy.discogs_folder_id
                    .map(|id| id.to_string())
                    .unwrap_or_default(),
                copy.discogs_instance_id
                    .map(|id| id.to_string())
                    .unwrap_or_default(),
                copy.media_libraries
                    .iter()
                    .map(|library| library.name.as_str())
                    .collect::<Vec<_>>()
                    .join("; "),
                copy.created_at.to_rfc3339(),
            ];
            for disc in &copy.discs {
                let medium = release
                    .media
                    .iter()
                    .find(|medium| medium.id == disc.medium_id);
                let mut row = fields.clone();
                row.extend(copy_fields.iter().cloned());
                row.extend([
                    disc.id.to_string(),
                    disc.position.to_string(),
                    release.media.len().to_string(),
                    medium
                        .and_then(|medium| medium.title.as_ref())
                        .map(|title| title.original().to_owned())
                        .unwrap_or_default(),
                    word(&disc.format),
                    medium
                        .map(|medium| medium.disc_ids.join("; "))
                        .unwrap_or_default(),
                    medium
                        .map(|medium| medium.tracks.len().to_string())
                        .unwrap_or_default(),
                    disc.media_condition.as_ref().map(word).unwrap_or_default(),
                    disc.missing.to_string(),
                    word(&disc.rip_state),
                ]);
                row.extend(release_tail.iter().cloned());
                row.push(copy_tail.clone());
                write_row(&mut out, &row);
            }
            // A Copy without Discs (a Digital one, or one of a Release
            // without Media) is a row of its own, its Disc fields empty.
            if copy.discs.is_empty() {
                let mut row = fields.clone();
                row.extend(copy_fields.iter().cloned());
                row.extend(std::iter::repeat_n(String::new(), DISC_COLUMNS));
                row.extend(release_tail.iter().cloned());
                row.push(copy_tail.clone());
                write_row(&mut out, &row);
            }
        }
    }
    out
}

/// Every Variant tag of the exported Releases' titles and of the names in
/// their Artist credits, sorted.
fn variant_tags(export: &CatalogueExport) -> Vec<String> {
    let mut tags = BTreeSet::new();
    for exported in &export.releases {
        let release = &exported.release;
        let names = release
            .artist_credit
            .entries
            .iter()
            .map(|entry| entry.name());
        for text in std::iter::once(&release.title).chain(names) {
            tags.extend(
                text.variants()
                    .map(|variant| variant.tag().as_str().to_owned()),
            );
        }
    }
    tags.into_iter().collect()
}

/// The form of `text` the User is shown.
fn displayed(text: &Text) -> String {
    display::resolve(|preferences| text.resolve(preferences).value().to_owned())
}

/// `text`'s Variant tagged `tag`, or nothing.
fn variant(text: &Text, tag: &str) -> String {
    text.variants()
        .find(|variant| variant.tag().as_str() == tag)
        .map(|variant| variant.value().to_owned())
        .unwrap_or_default()
}

/// `credit` with each name in its Variant tagged `tag`, or its Original
/// when it has none; nothing when no name has one.
fn credit_variant(credit: &ArtistCredit, tag: &str) -> String {
    let has_one = credit
        .entries
        .iter()
        .any(|entry| !variant(entry.name(), tag).is_empty());
    if !has_one {
        return String::new();
    }
    credit
        .entries
        .iter()
        .map(|entry| {
            let name = variant(entry.name(), tag);
            let name = if name.is_empty() {
                entry.name().original().to_owned()
            } else {
                name
            };
            name + &entry.join_phrase
        })
        .collect()
}

fn optional(value: &Option<String>) -> String {
    value.clone().unwrap_or_default()
}

/// A value as its JSON string, such as `"VG+"` or `"not_ripped"`.
fn word<T: Serialize>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(word)) => word,
        Ok(other) => other.to_string(),
        Err(_) => String::new(),
    }
}

/// `fields` as one CSV line (RFC 4180): a field with a comma, a quote or a
/// line break is quoted, with its quotes doubled. Lines end with CRLF.
fn write_row(out: &mut String, fields: &[String]) {
    for (i, field) in fields.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        if field.contains([',', '"', '\n', '\r']) {
            out.push('"');
            out.push_str(&field.replace('"', "\"\""));
            out.push('"');
        } else {
            out.push_str(field);
        }
    }
    out.push_str("\r\n");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(fields: &[&str]) -> String {
        let fields: Vec<String> = fields.iter().map(|field| (*field).to_owned()).collect();
        let mut out = String::new();
        write_row(&mut out, &fields);
        out
    }

    #[test]
    fn fields_are_quoted_only_when_they_must_be() {
        assert_eq!(row(&["a", "", "初恋"]), "a,,初恋\r\n");
        assert_eq!(
            row(&["a, b", "say \"hi\""]),
            "\"a, b\",\"say \"\"hi\"\"\"\r\n"
        );
        assert_eq!(
            row(&["line\nbreak", "cr\r"]),
            "\"line\nbreak\",\"cr\r\"\r\n"
        );
    }

    #[test]
    fn words_are_their_json_strings() {
        assert_eq!(word(&Condition::VeryGoodPlus), "VG+");
        assert_eq!(word(&SleeveCondition::NoCover), "No Cover");
        assert_eq!(word(&RipState::NotRipped), "not_ripped");
    }
}
