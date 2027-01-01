//! Artist credits: the ordered Artists a Release or Track is credited to.
//!
//! A credit is a list of entries, each an [`Artist`], the name it is
//! credited as when that differs from the Artist's own (such as a
//! one-off spelling), and the joining phrase that follows it (`" feat. "`,
//! `" & "`). The credit reads as each entry's name followed by its joining
//! phrase, in order.
//!
//! A credit belongs to exactly one owner, like a [`Text`]: a Release or
//! Track keeps its [`ArtistCreditId`] in an `artist_credit_id` column, never
//! shared, and attaches the `delete_owned_artist_credits` trigger so the
//! credit goes with it:
//!
//! ```sql
//! CREATE TABLE releases (
//!     ...
//!     artist_credit_id bigint NOT NULL UNIQUE REFERENCES artist_credits,
//!     ...
//! );
//! CREATE TRIGGER releases_delete_artist_credits
//!     AFTER DELETE OR UPDATE OF artist_credit_id ON releases
//!     FOR EACH ROW EXECUTE FUNCTION delete_owned_artist_credits('artist_credit_id');
//! ```
//!
//! The owner's request body takes an [`ArtistCreditInput`] inline and its
//! transaction stores it with [`insert`] (or [`replace`] on update); its
//! response shows the [`ArtistCredit`] inline, loaded with [`load_many`].
//! The API never exposes the id. An Artist can't be deleted while a credit
//! names it.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use unicode_normalization::UnicodeNormalization;
use utoipa::ToSchema;

use crate::{
    artists::{self, Artist},
    error::ApiError,
    text::{self, Preferences, Text, TextId},
};

/// The most entries a credit can have.
pub const ENTRIES_MAX: usize = 100;

/// The longest joining phrase, in characters.
pub const JOIN_PHRASE_MAX_CHARS: usize = 50;

/// The id of a stored Artist credit. Internal to the server: the API shows a
/// credit inline in its owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, sqlx::Type)]
#[sqlx(transparent)]
pub struct ArtistCreditId(i64);

/// An Artist credit to store, as a request body gives it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(try_from = "ArtistCreditInputBody")]
#[schema(example = json!({
    "entries": [
        {"artist_id": 1, "join_phrase": " feat. "},
        {"artist_id": 2, "credited_name": {"original": "Ringo"}},
    ],
}))]
pub struct ArtistCreditInput {
    /// The Artists in the order they are credited: at least one, at most
    /// 100.
    entries: Vec<ArtistCreditEntryInput>,
}

/// One Artist in an Artist credit to store.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ArtistCreditEntryInput {
    pub artist_id: i64,
    /// The name as printed in this credit, when it differs from the
    /// Artist's own. Left out or `null`, the Artist's name.
    #[serde(default)]
    pub credited_name: Option<Text>,
    /// What follows the name, such as `" feat. "` or `" & "`, spaces
    /// included; at most 50 characters. Left out, nothing.
    #[serde(default)]
    #[schema(example = " feat. ")]
    pub join_phrase: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ArtistCreditInputBody {
    entries: Vec<ArtistCreditEntryInput>,
}

impl TryFrom<ArtistCreditInputBody> for ArtistCreditInput {
    type Error = String;

    fn try_from(body: ArtistCreditInputBody) -> Result<Self, String> {
        Self::new(body.entries)
    }
}

impl ArtistCreditInput {
    /// A credit of `entries`, in order, with their joining phrases
    /// NFC-normalised (but not trimmed). An error message unless there are 1
    /// to [`ENTRIES_MAX`] entries and every joining phrase is at most
    /// [`JOIN_PHRASE_MAX_CHARS`] long, without control characters.
    pub fn new(entries: Vec<ArtistCreditEntryInput>) -> Result<Self, String> {
        if entries.is_empty() {
            return Err("an Artist credit needs at least one Artist".to_owned());
        }
        if entries.len() > ENTRIES_MAX {
            return Err(format!(
                "an Artist credit has at most {ENTRIES_MAX} Artists"
            ));
        }
        let entries = entries
            .into_iter()
            .map(|mut entry| {
                entry.join_phrase = entry.join_phrase.nfc().collect();
                if entry.join_phrase.chars().count() > JOIN_PHRASE_MAX_CHARS {
                    return Err(format!(
                        "the joining phrase {:?} is longer than {JOIN_PHRASE_MAX_CHARS} characters",
                        entry.join_phrase
                    ));
                }
                if entry.join_phrase.chars().any(char::is_control) {
                    return Err(format!(
                        "the joining phrase {:?} has control characters",
                        entry.join_phrase
                    ));
                }
                Ok(entry)
            })
            .collect::<Result<_, _>>()?;
        Ok(Self { entries })
    }

    pub fn entries(&self) -> &[ArtistCreditEntryInput] {
        &self.entries
    }

    /// The entries to change in place, such as their credited names'
    /// Variants; there stay as many, so the credit stays valid.
    pub fn entries_mut(&mut self) -> &mut [ArtistCreditEntryInput] {
        &mut self.entries
    }
}

/// The ordered Artists a Release or Track is credited to. It serialises
/// with `display` too, the credit as the reader is shown it
/// ([`text::display`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtistCredit {
    pub entries: Vec<ArtistCreditEntry>,
    pub original: String,
}

impl Serialize for ArtistCredit {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut credit = serializer.serialize_struct("ArtistCredit", 3)?;
        credit.serialize_field("entries", &self.entries)?;
        credit.serialize_field("original", &self.original)?;
        credit.serialize_field("display", &text::display::resolve(|p| self.resolve(p)))?;
        credit.end()
    }
}

// The schema of `ArtistCredit`, which serialises by hand. Its doc comment
// is the schema's description.
/// The ordered Artists a Release or Track is credited to.
#[derive(ToSchema)]
#[schema(as = ArtistCredit)]
#[allow(dead_code)]
struct ArtistCreditSchema {
    /// In the order they are credited.
    entries: Vec<ArtistCreditEntry>,
    /// The credit as printed: each entry's credited name (or else its
    /// Artist's name), Original form, followed by its joining phrase.
    #[schema(example = "宇多田ヒカル feat. 椎名林檎")]
    original: String,
    /// The credit as the signed-in User is shown it: each entry's name in
    /// the form their display preferences pick for it, on its own (so an
    /// Artist without the preferred Variant shows its next form without
    /// changing the others), followed by its joining phrase.
    #[schema(example = "Utada Hikaru feat. Shiina Ringo")]
    display: String,
}

impl utoipa::PartialSchema for ArtistCredit {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::Schema> {
        ArtistCreditSchema::schema()
    }
}

impl ToSchema for ArtistCredit {
    fn name() -> std::borrow::Cow<'static, str> {
        ArtistCreditSchema::name()
    }

    fn schemas(schemas: &mut Vec<(String, utoipa::openapi::RefOr<utoipa::openapi::Schema>)>) {
        ArtistCreditSchema::schemas(schemas);
    }
}

/// One Artist in an Artist credit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ArtistCreditEntry {
    pub artist: Artist,
    /// The name as printed in this credit, when it differs from the
    /// Artist's own; `null` means the Artist's name.
    pub credited_name: Option<Text>,
    /// What follows the name, such as `" feat. "` or `" & "`, spaces
    /// included; may be empty.
    #[schema(example = " feat. ")]
    pub join_phrase: String,
}

impl ArtistCreditEntry {
    /// The name this entry shows: its credited name, or else its Artist's.
    pub fn name(&self) -> &Text {
        self.credited_name.as_ref().unwrap_or(&self.artist.name)
    }
}

impl ArtistCredit {
    fn new(entries: Vec<ArtistCreditEntry>) -> Self {
        let original = entries
            .iter()
            .flat_map(|entry| [entry.name().original(), entry.join_phrase.as_str()])
            .collect();
        Self { entries, original }
    }

    /// The input that stores this credit again as it is.
    pub fn to_input(&self) -> ArtistCreditInput {
        ArtistCreditInput {
            entries: self
                .entries
                .iter()
                .map(|entry| ArtistCreditEntryInput {
                    artist_id: entry.artist.id,
                    credited_name: entry.credited_name.clone(),
                    join_phrase: entry.join_phrase.clone(),
                })
                .collect(),
        }
    }

    /// The credit as `preferences` would show it: each entry's name resolved
    /// on its own, so an Artist without the preferred Variant falls back to
    /// its next form without changing the others.
    pub fn resolve(&self, preferences: &Preferences) -> String {
        self.entries
            .iter()
            .flat_map(|entry| {
                [
                    entry.name().resolve(preferences).value(),
                    entry.join_phrase.as_str(),
                ]
            })
            .collect()
    }
}

/// Lock the Artists `input` names against deletion until the transaction
/// ends, and load them. `BadRequest` naming the first that doesn't exist.
async fn credited_artists(
    db: &mut PgConnection,
    input: &ArtistCreditInput,
) -> Result<HashMap<i64, Artist>, ApiError> {
    let ids: Vec<i64> = input.entries.iter().map(|entry| entry.artist_id).collect();
    sqlx::query!(
        "SELECT id FROM artists WHERE id = ANY ($1) FOR KEY SHARE",
        &ids,
    )
    .fetch_all(&mut *db)
    .await?;
    let artists = artists::get_many(db, &ids).await?;
    if let Some(missing) = ids.iter().find(|id| !artists.contains_key(id)) {
        return Err(ApiError::BadRequest(format!(
            "there is no Artist {missing}"
        )));
    }
    Ok(artists)
}

/// The credit `input` describes, without storing it: what the owner's
/// response will show once it is stored. `BadRequest` for an Artist that
/// doesn't exist.
pub async fn preview(
    db: &mut PgConnection,
    input: &ArtistCreditInput,
) -> Result<ArtistCredit, ApiError> {
    let artists = credited_artists(db, input).await?;
    let entries = input
        .entries
        .iter()
        .map(|entry| ArtistCreditEntry {
            artist: artists[&entry.artist_id].clone(),
            credited_name: entry.credited_name.clone(),
            join_phrase: entry.join_phrase.clone(),
        })
        .collect();
    Ok(ArtistCredit::new(entries))
}

/// Store a new credit and return its id, for the owner to reference.
/// `BadRequest` for an Artist that doesn't exist. Call it inside the owner's
/// transaction.
pub async fn insert(
    db: &mut PgConnection,
    input: &ArtistCreditInput,
) -> Result<ArtistCreditId, ApiError> {
    let id = sqlx::query_scalar!(
        r#"INSERT INTO artist_credits DEFAULT VALUES RETURNING id AS "id: ArtistCreditId""#
    )
    .fetch_one(&mut *db)
    .await?;
    insert_entries(db, id, input).await?;
    Ok(id)
}

/// Replace the entries of the credit `id` with `input`'s. Errors as for
/// [`insert`], and `NotFound` if there is no such credit. Call it inside
/// the owner's transaction.
pub async fn replace(
    db: &mut PgConnection,
    id: ArtistCreditId,
    input: &ArtistCreditInput,
) -> Result<(), ApiError> {
    sqlx::query_scalar!(
        "SELECT id FROM artist_credits WHERE id = $1 FOR UPDATE",
        id as ArtistCreditId,
    )
    .fetch_optional(&mut *db)
    .await?
    .ok_or(ApiError::NotFound)?;
    // The entries' trigger deletes their credited names.
    sqlx::query!(
        "DELETE FROM artist_credit_entries WHERE credit_id = $1",
        id as ArtistCreditId,
    )
    .execute(&mut *db)
    .await?;
    insert_entries(db, id, input).await
}

async fn insert_entries(
    db: &mut PgConnection,
    id: ArtistCreditId,
    input: &ArtistCreditInput,
) -> Result<(), ApiError> {
    credited_artists(db, input).await?;
    let mut positions = Vec::with_capacity(input.entries.len());
    let mut artist_ids = Vec::with_capacity(input.entries.len());
    let mut name_ids: Vec<Option<TextId>> = Vec::with_capacity(input.entries.len());
    let mut join_phrases = Vec::with_capacity(input.entries.len());
    for (position, entry) in (0_i16..).zip(&input.entries) {
        positions.push(position);
        artist_ids.push(entry.artist_id);
        name_ids.push(match &entry.credited_name {
            Some(name) => Some(text::store::insert(&mut *db, name).await?),
            None => None,
        });
        join_phrases.push(entry.join_phrase.as_str());
    }
    sqlx::query!(
        r#"
        INSERT INTO artist_credit_entries
            (credit_id, position, artist_id, credited_name_id, join_phrase)
        SELECT $1, e.position, e.artist_id, e.credited_name_id, e.join_phrase
        FROM UNNEST($2::smallint[], $3::bigint[], $4::bigint[], $5::text[])
            AS e (position, artist_id, credited_name_id, join_phrase)
        "#,
        id as ArtistCreditId,
        &positions,
        &artist_ids,
        &name_ids as &[Option<TextId>],
        &join_phrases as &[&str],
    )
    .execute(&mut *db)
    .await?;
    Ok(())
}

/// Load one credit. `None` if there is no such credit.
pub async fn load(db: &mut PgConnection, id: ArtistCreditId) -> sqlx::Result<Option<ArtistCredit>> {
    Ok(load_many(db, &[id]).await?.remove(&id))
}

/// Load several credits at once, such as a Release's and all its Tracks',
/// in a fixed number of queries. Ids with no credit are missing from the
/// map.
pub async fn load_many(
    db: &mut PgConnection,
    ids: &[ArtistCreditId],
) -> sqlx::Result<HashMap<ArtistCreditId, ArtistCredit>> {
    let rows = sqlx::query!(
        r#"
        SELECT c.id AS "credit_id!: ArtistCreditId", e.artist_id AS "artist_id?",
               e.credited_name_id AS "credited_name_id: TextId",
               e.join_phrase AS "join_phrase?"
        FROM artist_credits c
        LEFT JOIN artist_credit_entries e ON e.credit_id = c.id
        WHERE c.id = ANY ($1)
        ORDER BY c.id, e.position
        "#,
        ids as &[ArtistCreditId],
    )
    .fetch_all(&mut *db)
    .await?;
    let artist_ids: Vec<i64> = rows
        .iter()
        .filter_map(|row| row.artist_id)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let name_ids: Vec<TextId> = rows.iter().filter_map(|row| row.credited_name_id).collect();
    let artists = artists::get_many(&mut *db, &artist_ids).await?;
    let mut names = text::store::load_many(&mut *db, &name_ids).await?;

    let mut entries: HashMap<ArtistCreditId, Vec<ArtistCreditEntry>> = HashMap::new();
    for row in rows {
        let credit = entries.entry(row.credit_id).or_default();
        // A credit with no entries yet, inside a transaction storing it.
        let (Some(artist_id), Some(join_phrase)) = (row.artist_id, row.join_phrase) else {
            continue;
        };
        let artist = artists
            .get(&artist_id)
            .cloned()
            .ok_or(sqlx::Error::RowNotFound)?;
        let credited_name = match row.credited_name_id {
            Some(id) => Some(names.remove(&id).ok_or(sqlx::Error::RowNotFound)?),
            None => None,
        };
        credit.push(ArtistCreditEntry {
            artist,
            credited_name,
            join_phrase,
        });
    }
    Ok(entries
        .into_iter()
        .map(|(id, entries)| (id, ArtistCredit::new(entries)))
        .collect())
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use sqlx::PgPool;

    use super::*;
    use crate::artists::ArtistInput;

    fn entry(artist_id: i64, join_phrase: &str) -> ArtistCreditEntryInput {
        ArtistCreditEntryInput {
            artist_id,
            credited_name: None,
            join_phrase: join_phrase.to_owned(),
        }
    }

    #[test]
    fn input_is_checked() {
        assert!(ArtistCreditInput::new(vec![]).is_err());
        assert!(ArtistCreditInput::new(vec![entry(1, ""); ENTRIES_MAX + 1]).is_err());
        assert!(ArtistCreditInput::new(vec![entry(1, ""); ENTRIES_MAX]).is_ok());
        assert!(ArtistCreditInput::new(vec![entry(1, &"&".repeat(51))]).is_err());
        assert!(ArtistCreditInput::new(vec![entry(1, " &\n")]).is_err());
        // Spaces are kept; the phrase is NFC-normalised.
        let input = ArtistCreditInput::new(vec![entry(1, " e\u{301} ")]).unwrap();
        assert_eq!(input.entries()[0].join_phrase, " \u{e9} ");
    }

    #[test]
    fn api_input_shape() {
        let input: ArtistCreditInput = serde_json::from_value(json!({
            "entries": [
                {"artist_id": 1, "join_phrase": " & "},
                {"artist_id": 2, "credited_name": {"original": "Ringo"}},
            ],
        }))
        .unwrap();
        assert_eq!(input.entries()[0].join_phrase, " & ");
        assert_eq!(input.entries()[1].join_phrase, "");
        assert_eq!(
            input.entries()[1]
                .credited_name
                .as_ref()
                .unwrap()
                .original(),
            "Ringo"
        );
        let error =
            serde_json::from_value::<ArtistCreditInput>(json!({"entries": []})).unwrap_err();
        assert!(error.to_string().contains("at least one Artist"), "{error}");
        assert!(
            serde_json::from_value::<ArtistCreditInput>(
                json!({"entries": [{"artist_id": 1, "name": "x"}]})
            )
            .is_err()
        );
    }

    async fn artist(pool: &PgPool, name: Text) -> Artist {
        artists::create(pool, &ArtistInput::new(name, None, None, None))
            .await
            .unwrap()
    }

    /// The number of rows in `table`, one of a fixed few.
    async fn count(pool: &PgPool, table: &'static str) -> i64 {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
            .fetch_one(pool)
            .await
            .unwrap()
    }

    #[sqlx::test(migrator = "crate::db::MIGRATOR")]
    async fn stores_replaces_and_loads(pool: PgPool) {
        let utada = artist(
            &pool,
            Text::new("宇多田ヒカル", [("ja-Latn", "Utada Hikaru")]).unwrap(),
        )
        .await;
        let shiina = artist(&pool, Text::original_only("椎名林檎").unwrap()).await;
        let mut conn = pool.acquire().await.unwrap();

        let input = ArtistCreditInput::new(vec![
            entry(utada.id, " feat. "),
            ArtistCreditEntryInput {
                credited_name: Some(Text::new("林檎", [("ja-Latn", "Ringo")]).unwrap()),
                ..entry(shiina.id, "")
            },
        ])
        .unwrap();
        let id = insert(&mut conn, &input).await.unwrap();
        let credit = load(&mut conn, id).await.unwrap().unwrap();
        assert_eq!(credit, preview(&mut conn, &input).await.unwrap());
        assert_eq!(credit.original, "宇多田ヒカル feat. 林檎");
        assert_eq!(credit.entries[0].artist, utada);
        let romanised = Preferences::parse(&["ja-Latn"]).unwrap();
        assert_eq!(credit.resolve(&romanised), "Utada Hikaru feat. Ringo");

        let swapped =
            ArtistCreditInput::new(vec![entry(shiina.id, " × "), entry(utada.id, "")]).unwrap();
        replace(&mut conn, id, &swapped).await.unwrap();
        let credit = load(&mut conn, id).await.unwrap().unwrap();
        assert_eq!(credit.original, "椎名林檎 × 宇多田ヒカル");
        // The credited name went with its entry; the Artists' names stay.
        assert_eq!(count(&pool, "texts").await, 2);
        assert!(
            load(&mut conn, ArtistCreditId(i64::MAX))
                .await
                .unwrap()
                .is_none()
        );
    }

    #[sqlx::test(migrator = "crate::db::MIGRATOR")]
    async fn unknown_artists_are_bad_requests(pool: PgPool) {
        let mut conn = pool.acquire().await.unwrap();
        let input = ArtistCreditInput::new(vec![entry(42, "")]).unwrap();
        let error = insert(&mut conn, &input).await.unwrap_err();
        assert!(
            matches!(&error, ApiError::BadRequest(message) if message == "there is no Artist 42"),
            "{error:?}"
        );
        assert!(matches!(
            replace(&mut conn, ArtistCreditId(7), &input).await,
            Err(ApiError::NotFound)
        ));
    }

    #[sqlx::test(migrator = "crate::db::MIGRATOR")]
    async fn deleting_the_owner_deletes_its_credit(pool: PgPool) {
        for statement in [
            "CREATE TABLE widgets (
                id int PRIMARY KEY,
                artist_credit_id bigint UNIQUE REFERENCES artist_credits
            )",
            "CREATE TRIGGER widgets_delete_artist_credits
                AFTER DELETE OR UPDATE OF artist_credit_id ON widgets
                FOR EACH ROW EXECUTE FUNCTION delete_owned_artist_credits('artist_credit_id')",
        ] {
            sqlx::query(statement).execute(&pool).await.unwrap();
        }
        let a = artist(&pool, Text::original_only("A").unwrap()).await;
        let mut conn = pool.acquire().await.unwrap();
        let input = ArtistCreditInput::new(vec![ArtistCreditEntryInput {
            credited_name: Some(Text::original_only("Ay").unwrap()),
            ..entry(a.id, "")
        }])
        .unwrap();
        let first = insert(&mut conn, &input).await.unwrap();
        let second = insert(&mut conn, &input).await.unwrap();
        sqlx::query("INSERT INTO widgets VALUES (1, $1)")
            .bind(first)
            .execute(&pool)
            .await
            .unwrap();

        sqlx::query("UPDATE widgets SET artist_credit_id = $1")
            .bind(second)
            .execute(&pool)
            .await
            .unwrap();
        assert!(load(&mut conn, first).await.unwrap().is_none());
        sqlx::query("DELETE FROM widgets")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(count(&pool, "artist_credits").await, 0);
        assert_eq!(count(&pool, "artist_credit_entries").await, 0);
        // Only the Artist's own name is left.
        assert_eq!(count(&pool, "texts").await, 1);
    }
}
