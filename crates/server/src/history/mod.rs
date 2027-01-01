//! The edit history (ADR 0012, #540): who changed what, and undoing it.
//!
//! Every new revision of a Release, Artist, Copy, Collection, Location or
//! Media library is a **Change**: the fields that changed, each with its old
//! and new value. A creation's Change holds every field, and a deletion's
//! the object's final state. Everything one request or one system run
//! changed is a **Change set**.
//!
//! - **What an object is**, as the history sees it, is a jsonb object of
//!   fields that the database works out (`history_states`, in the
//!   migration): what its `PUT` body holds, with its Media, Tracks, Discs,
//!   Photos and Grants as fields of their own (`medium:3`, `track:12`,
//!   `disc:4`, `photo:2`, `grant:5`, `user_group_grant:3`). A Change is the
//!   difference between two of them. A User group's Grant keeps the group's
//!   name then beside its old and new value, since the group may go.
//! - **Recording** ([`Tracker`]): the code that changes an object reads what
//!   it is first ([`Tracker::before`], after locking it), or notes it as new
//!   ([`Tracker::created`]), and [`Tracker::record`]s the Changes before it
//!   commits, in the same transaction. Nothing changes without its history.
//!   `history::check` (debug builds) holds every request in the tests to
//!   that.
//! - **Who and how** ([`Author`]): every request runs with one ([`layer`]),
//!   which the [`crate::auth::User`] extractor fills in ([`signed_in`]); the
//!   MCP server hands its tools' requests one of its own, with the tool. A
//!   system run says what it is ([`set_run`]), and one spawned off a
//!   request carries the request's Author with it ([`scope`]). Each
//!   transaction adds its Changes to the Author's Change set, made by the
//!   first.
//!
//! [`read`] answers an object's history and the feed of Change sets, under
//! the objects' own visibility; [`undo`] puts a Change set's old values back
//! through the routes' own code.

#[cfg(debug_assertions)]
pub mod check;
pub mod read;
pub mod restore;
pub mod undo;

use std::{
    cell::RefCell,
    collections::{BTreeSet, HashMap},
    future::Future,
};

use axum::{extract::Request, middleware::Next, response::Response};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sqlx::{PgConnection, PgExecutor};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{
    auth::{Credential, User},
    personal_tokens::TokenKind,
};

/// What a Change is about: an object that has revisions.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    ToSchema,
    sqlx::Type,
)]
#[sqlx(type_name = "history_object", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
#[schema(as = HistoryObject)]
pub enum Kind {
    Release,
    Artist,
    Copy,
    Collection,
    Location,
    MediaLibrary,
}

impl Kind {
    pub const ALL: [Self; 6] = [
        Self::Release,
        Self::Artist,
        Self::Copy,
        Self::Collection,
        Self::Location,
        Self::MediaLibrary,
    ];

    /// Its name in the glossary.
    pub fn name(self) -> &'static str {
        match self {
            Self::Release => "Release",
            Self::Artist => "Artist",
            Self::Copy => "Copy",
            Self::Collection => "Collection",
            Self::Location => "Location",
            Self::MediaLibrary => "Media library",
        }
    }

    /// Its page in the web app: `/releases/3`, `/locations?location=3`.
    pub fn page(self, id: i64) -> String {
        match self {
            Self::Location => format!("/locations?location={id}"),
            _ => format!("/{}/{id}", self.path()),
        }
    }

    /// Where it is in the API: `releases` for `/api/releases/3`.
    pub fn path(self) -> &'static str {
        match self {
            Self::Release => "releases",
            Self::Artist => "artists",
            Self::Copy => "copies",
            Self::Collection => "collections",
            Self::Location => "locations",
            Self::MediaLibrary => "media-libraries",
        }
    }
}

/// How a Change set's request came.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "change_via", rename_all = "lowercase")]
#[serde(rename_all = "lowercase")]
#[schema(as = ChangeVia)]
pub enum Via {
    /// A session in the web app.
    Web,
    /// A personal API token, on the REST API.
    Token,
    /// The MCP server, with a personal API token.
    Mcp,
    /// The Mac app, with its Device token.
    Device,
    /// The server itself, with no request: a run it scheduled, or one it
    /// carries on with after the request that started it.
    System,
}

/// The system run that made a Change set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "system_run", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
#[schema(as = SystemRun)]
pub enum Run {
    /// A Pull from MusicBrainz or Discogs into a Release (or a Release
    /// made from a source's release).
    Pull,
    /// A Discogs pull: a Collection's Copies brought in line with its
    /// Discogs account.
    DiscogsPull,
    /// Pushing a Copy to Discogs, which files it in a folder.
    DiscogsPush,
    /// Confirming Found albums.
    Confirm,
    /// A Merge of two Artists.
    Merge,
    /// Accepting Suggested Copies.
    SuggestedCopies,
    /// A Rip session linking a Release to MusicBrainz or adding a disc ID.
    Rip,
    /// Linking Suggested links, one or every Strong one (#697).
    SuggestedLink,
    /// A Fill-in pull over many Releases or Artists (#869).
    FillIn,
}

/// What a Change did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "change_action", rename_all = "lowercase")]
#[serde(rename_all = "lowercase")]
#[schema(as = ChangeAction)]
pub enum Action {
    Created,
    Changed,
    Deleted,
}

/// Who is changing things, and how: the Change set a request's or run's
/// Changes go to.
#[derive(Debug, Clone)]
pub struct Author {
    /// The Change set, which its first transaction makes.
    key: Uuid,
    /// The User, by id and name.
    pub user: Option<(i64, String)>,
    pub via: Via,
    /// The token, by id and name.
    pub token: Option<(i64, String)>,
    /// The MCP tool.
    pub tool: Option<String>,
    pub run: Option<Run>,
    /// The Change set this undoes.
    pub undoes: Option<i64>,
}

impl Author {
    /// Nobody yet, in a Change set of its own: what a request starts with,
    /// until a User signs in.
    pub fn new() -> Self {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).expect("the system has randomness");
        Self {
            key: uuid::Builder::from_random_bytes(bytes).into_uuid(),
            user: None,
            via: Via::System,
            token: None,
            tool: None,
            run: None,
            undoes: None,
        }
    }

    /// A system run the server makes itself, started by `user` if anyone.
    pub fn system(run: Run, user: Option<&User>) -> Self {
        Self {
            user: user.map(|user| (user.id, user.name.clone())),
            run: Some(run),
            ..Self::new()
        }
    }

    /// `user` with `token`, calling the MCP tool `tool`.
    pub fn mcp(user: &User, token: &crate::personal_tokens::Authenticated, tool: &str) -> Self {
        Self {
            user: Some((user.id, user.name.clone())),
            via: Via::Mcp,
            token: Some((token.id, token.name.clone())),
            tool: Some(tool.to_owned()),
            ..Self::new()
        }
    }

    /// The key of the Change set it adds to.
    pub fn key(&self) -> Uuid {
        self.key
    }

    /// This Author, adding to the Change set `key` instead: a run carried
    /// on after it stopped (#869).
    pub fn with_key(self, key: Uuid) -> Self {
        Self { key, ..self }
    }

    /// This Author, carrying on without its request: the same Change set,
    /// as `run`.
    pub fn carried_on(&self, run: Run) -> Self {
        Self {
            run: Some(run),
            ..self.clone()
        }
    }
}

impl Default for Author {
    fn default() -> Self {
        Self::new()
    }
}

tokio::task_local! {
    static AUTHOR: RefCell<Author>;
}

/// Run `future` with `author`: a system run, or one carried on from a
/// request (`tokio::spawn(history::scope(…))`).
pub async fn scope<F: Future>(author: Author, future: F) -> F::Output {
    AUTHOR.scope(RefCell::new(author), future).await
}

/// The layer that gives every request an [`Author`]: the one the server
/// put in its extensions (the MCP server's), or a new one.
pub async fn layer(request: Request, next: Next) -> Response {
    let author = request
        .extensions()
        .get::<Author>()
        .cloned()
        .unwrap_or_default();
    scope(author, next.run(request)).await
}

/// The request is `user`'s, by `credential`. An Author the server made for
/// it already (the MCP server's) is kept. Does nothing outside a [`scope`].
pub fn signed_in(user: &User, credential: &Credential) {
    let _ = AUTHOR.try_with(|author| {
        let mut author = author.borrow_mut();
        if author.user.is_some() {
            return;
        }
        author.user = Some((user.id, user.name.clone()));
        match credential {
            Credential::Session => author.via = Via::Web,
            Credential::PersonalToken(token) => {
                author.via = match token.kind {
                    TokenKind::Personal => Via::Token,
                    TokenKind::Device => Via::Device,
                };
                author.token = Some((token.id, token.name.clone()));
            }
        }
    });
}

/// What follows in this request (or run) is `run`, unless it is another
/// run already: confirming a Found album pulls its Release, say, and is
/// still a confirmation.
pub fn set_run(run: Run) {
    let _ = AUTHOR.try_with(|author| {
        author.borrow_mut().run.get_or_insert(run);
    });
}

/// What follows in this request undoes the Change set `id`.
pub(crate) fn set_undoes(id: i64) {
    let _ = AUTHOR.try_with(|author| author.borrow_mut().undoes = Some(id));
}

/// The Author of what is being done now: the request's or run's, or outside
/// any, a system one of its own.
pub fn current() -> Author {
    AUTHOR
        .try_with(|author| author.borrow().clone())
        .unwrap_or_default()
}

/// Run `future` to its end as the [`current`] Author, even if the request
/// that asked for it is dropped meanwhile (its client went away): for a
/// change that something must follow once it is committed, such as telling
/// the event bus who may see a Collection no longer.
pub async fn uninterrupted<F>(future: F) -> F::Output
where
    F: Future + Send + 'static,
    F::Output: Send,
{
    match tokio::spawn(scope(current(), future)).await {
        Ok(output) => output,
        // Nothing cancels it, so it panicked: as if it had here.
        Err(error) => std::panic::resume_unwind(error.into_panic()),
    }
}

/// The id of the Change set what is being done now has made, if it has
/// made one yet: so a request can say which to undo (#697).
pub async fn current_change_set(db: impl PgExecutor<'_>) -> sqlx::Result<Option<i64>> {
    let key = current().key;
    sqlx::query_scalar!("SELECT id FROM change_sets WHERE key = $1", key)
        .fetch_optional(db)
        .await
}

/// The part of a Collection's fields that is a User group's Grant:
/// `user_group_grant:3`, User group 3's access.
pub(crate) const USER_GROUP_GRANT: &str = "user_group_grant";

/// An object as the history sees it (`history_states`).
#[derive(Debug, Clone)]
pub(crate) struct State {
    pub revision: i64,
    pub label: String,
    pub collection_ids: Vec<i64>,
    pub fields: Map<String, Value>,
    /// What the fields that are about something with a name of its own call
    /// it, by field: the User group of a `user_group_grant:3`. It isn't part
    /// of the object, so renaming the group changes no Collection.
    pub names: HashMap<String, String>,
}

/// What `ids` of `kind` are now, those that exist.
pub(crate) async fn states(
    db: &mut PgConnection,
    kind: Kind,
    ids: &[i64],
) -> sqlx::Result<HashMap<i64, State>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    // Each kind's function, called by name: a set-returning SQL function in
    // `FROM` is inlined into the query, which `history_states`' dispatch
    // would stop.
    macro_rules! read {
        ($sql:literal) => {
            sqlx::query_as!(StateRow, $sql, ids)
                .fetch_all(&mut *db)
                .await?
        };
    }
    let rows = match kind {
        Kind::Release => read!(
            r#"SELECT id AS "id!", revision AS "revision!", label AS "label!",
                      collection_ids AS "collection_ids!", fields AS "fields!"
               FROM history_releases($1)"#
        ),
        Kind::Artist => read!(
            r#"SELECT id AS "id!", revision AS "revision!", label AS "label!",
                      collection_ids AS "collection_ids!", fields AS "fields!"
               FROM history_artists($1)"#
        ),
        Kind::Copy => read!(
            r#"SELECT id AS "id!", revision AS "revision!", label AS "label!",
                      collection_ids AS "collection_ids!", fields AS "fields!"
               FROM history_copies($1)"#
        ),
        Kind::Collection => read!(
            r#"SELECT id AS "id!", revision AS "revision!", label AS "label!",
                      collection_ids AS "collection_ids!", fields AS "fields!"
               FROM history_collections($1)"#
        ),
        Kind::Location => read!(
            r#"SELECT id AS "id!", revision AS "revision!", label AS "label!",
                      collection_ids AS "collection_ids!", fields AS "fields!"
               FROM history_locations($1)"#
        ),
        Kind::MediaLibrary => read!(
            r#"SELECT id AS "id!", revision AS "revision!", label AS "label!",
                      collection_ids AS "collection_ids!", fields AS "fields!"
               FROM history_media_libraries($1)"#
        ),
    };
    let mut names: HashMap<i64, HashMap<String, String>> = HashMap::new();
    if kind == Kind::Collection {
        for row in sqlx::query!(
            "SELECT g.collection_id, ug.id, ug.name
             FROM collection_user_group_grants g JOIN user_groups ug ON ug.id = g.user_group_id
             WHERE g.collection_id = ANY ($1)",
            ids
        )
        .fetch_all(&mut *db)
        .await?
        {
            names
                .entry(row.collection_id)
                .or_default()
                .insert(format!("{USER_GROUP_GRANT}:{}", row.id), row.name);
        }
    }
    Ok(rows
        .into_iter()
        .map(|row| {
            let fields = match row.fields {
                Value::Object(fields) => fields,
                _ => Map::new(),
            };
            (
                row.id,
                State {
                    revision: row.revision,
                    label: row.label,
                    collection_ids: row.collection_ids,
                    fields,
                    names: names.remove(&row.id).unwrap_or_default(),
                },
            )
        })
        .collect())
}

/// A row of one of the `history_*` functions.
struct StateRow {
    id: i64,
    revision: i64,
    label: String,
    collection_ids: Vec<i64>,
    fields: Value,
}

/// One Change, ready to store.
#[derive(Debug, Clone, Serialize)]
struct NewChange {
    object: Kind,
    object_id: i64,
    action: Action,
    revision: i64,
    label: String,
    collection_ids: Vec<i64>,
    fields: Map<String, Value>,
}

/// `{"old": old, "new": new}`.
fn pair(old: Value, new: Value) -> Value {
    json!({"old": old, "new": new})
}

/// The Change from `before` to `after` (either missing: a creation or a
/// deletion), or `None` when nothing changed.
fn change(kind: Kind, id: i64, before: Option<&State>, after: Option<&State>) -> Option<NewChange> {
    let (action, mut fields, last): (_, Map<String, Value>, _) = match (before, after) {
        (None, None) => return None,
        (None, Some(after)) => (
            Action::Created,
            after
                .fields
                .iter()
                .map(|(field, value)| (field.clone(), pair(Value::Null, value.clone())))
                .collect(),
            after,
        ),
        (Some(before), None) => (
            Action::Deleted,
            before
                .fields
                .iter()
                .map(|(field, value)| (field.clone(), pair(value.clone(), Value::Null)))
                .collect(),
            before,
        ),
        (Some(before), Some(after)) => {
            let names: BTreeSet<&String> =
                before.fields.keys().chain(after.fields.keys()).collect();
            let fields: Map<String, Value> = names
                .into_iter()
                .filter_map(|field| {
                    let old = before.fields.get(field).unwrap_or(&Value::Null);
                    let new = after.fields.get(field).unwrap_or(&Value::Null);
                    (old != new).then(|| (field.clone(), pair(old.clone(), new.clone())))
                })
                .collect();
            if fields.is_empty() {
                return None;
            }
            (Action::Changed, fields, after)
        }
    };
    for (field, pair) in fields.iter_mut() {
        let name = [after, before]
            .into_iter()
            .flatten()
            .find_map(|state| state.names.get(field));
        if let (Some(name), Value::Object(pair)) = (name, pair) {
            pair.insert("name".to_owned(), json!(name));
        }
    }
    let mut collection_ids: Vec<i64> = before
        .into_iter()
        .chain(after)
        .flat_map(|state| state.collection_ids.iter().copied())
        .collect();
    collection_ids.sort_unstable();
    collection_ids.dedup();
    Some(NewChange {
        object: kind,
        object_id: id,
        action,
        revision: last.revision,
        label: last.label.clone(),
        collection_ids,
        fields,
    })
}

/// The objects a transaction changes, as they were before, to record what
/// it changed in them ([`Tracker::record`]) before it commits.
#[derive(Debug, Default)]
#[must_use = "record the Changes before committing"]
pub struct Tracker {
    tracked: Vec<(Kind, Vec<i64>, HashMap<i64, State>)>,
}

impl Tracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Note what `ids` of `kind` are now, before changing them. Lock them
    /// first, so nobody changes them in between.
    pub async fn before(
        &mut self,
        db: &mut PgConnection,
        kind: Kind,
        ids: &[i64],
    ) -> sqlx::Result<()> {
        let before = states(db, kind, ids).await?;
        self.tracked.push((kind, ids.to_vec(), before));
        Ok(())
    }

    /// `ids` of `kind` are new.
    pub fn created(&mut self, kind: Kind, ids: &[i64]) {
        self.tracked.push((kind, ids.to_vec(), HashMap::new()));
    }

    /// A Tracker of `kind`'s `ids` as they are now.
    pub async fn of(db: &mut PgConnection, kind: Kind, ids: &[i64]) -> sqlx::Result<Self> {
        let mut tracker = Self::new();
        tracker.before(db, kind, ids).await?;
        Ok(tracker)
    }

    /// A Tracker of `kind`'s new `ids`.
    pub fn of_created(kind: Kind, ids: &[i64]) -> Self {
        let mut tracker = Self::new();
        tracker.created(kind, ids);
        tracker
    }

    /// Record what changed in the objects noted, as the [`current`]
    /// Author's: one Change for each that changed, in the transaction
    /// `db` is in.
    pub async fn record(self, db: &mut PgConnection) -> sqlx::Result<()> {
        let mut changes: Vec<NewChange> = Vec::new();
        for (kind, ids, before) in self.tracked {
            let after = states(db, kind, &ids).await?;
            let mut seen = BTreeSet::new();
            changes.extend(
                ids.iter()
                    .filter(|id| seen.insert(**id))
                    .filter_map(|id| change(kind, *id, before.get(id), after.get(id))),
            );
        }
        if changes.is_empty() {
            return Ok(());
        }
        store(db, &current(), &changes).await
    }
}

/// Store `changes` in `author`'s Change set, made now if this is its first
/// transaction: one statement.
async fn store(db: &mut PgConnection, author: &Author, changes: &[NewChange]) -> sqlx::Result<()> {
    let (user_id, user_name) = author.user.clone().unzip();
    let (token_id, token_name) = author.token.clone().unzip();
    sqlx::query!(
        r#"
        WITH set AS (
            INSERT INTO change_sets (key, user_id, user_name, via, token_id, token_name, tool,
                                     run, undoes)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
            ON CONFLICT (key) DO UPDATE
                SET run = coalesce(change_sets.run, excluded.run),
                    undoes = coalesce(change_sets.undoes, excluded.undoes)
            RETURNING id
        )
        INSERT INTO changes (change_set_id, object, object_id, action, revision, label,
                             collection_ids, fields)
        SELECT set.id, c.object, c.object_id, c.action, c.revision, c.label, c.collection_ids,
               c.fields
        FROM set, jsonb_to_recordset($10) AS c(object history_object, object_id bigint,
                                               action change_action, revision bigint,
                                               label text, collection_ids bigint[],
                                               fields jsonb)
        "#,
        author.key,
        user_id,
        user_name,
        author.via as Via,
        token_id,
        token_name,
        author.tool,
        author.run as Option<Run>,
        author.undoes,
        serde_json::to_value(changes).unwrap_or_default(),
    )
    .execute(db)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(revision: i64, fields: Value) -> State {
        State {
            revision,
            label: "It".to_owned(),
            names: HashMap::new(),
            collection_ids: vec![1],
            fields: fields.as_object().unwrap().clone(),
        }
    }

    #[test]
    fn a_change_holds_only_what_changed() {
        let before = state(
            1,
            json!({"name": "A", "notes": null, "track:1": {"position": 1}}),
        );
        let after = state(
            2,
            json!({"name": "B", "notes": null, "track:2": {"position": 1}}),
        );
        let change = change(Kind::Location, 3, Some(&before), Some(&after)).unwrap();
        assert_eq!(change.action, Action::Changed);
        assert_eq!(change.revision, 2);
        assert_eq!(
            Value::Object(change.fields),
            json!({
                "name": {"old": "A", "new": "B"},
                "track:1": {"old": {"position": 1}, "new": null},
                "track:2": {"old": null, "new": {"position": 1}},
            })
        );
        assert!(super::change(Kind::Location, 3, Some(&before), Some(&before)).is_none());
    }

    #[test]
    fn creations_and_deletions_hold_every_field() {
        let it = state(4, json!({"name": "A", "notes": null}));
        let created = change(Kind::Location, 3, None, Some(&it)).unwrap();
        assert_eq!(created.action, Action::Created);
        assert_eq!(
            Value::Object(created.fields),
            json!({"name": {"old": null, "new": "A"}, "notes": {"old": null, "new": null}})
        );
        let deleted = change(Kind::Location, 3, Some(&it), None).unwrap();
        assert_eq!(deleted.action, Action::Deleted);
        assert_eq!(deleted.revision, 4);
        assert_eq!(
            Value::Object(deleted.fields),
            json!({"name": {"old": "A", "new": null}, "notes": {"old": null, "new": null}})
        );
    }
}
