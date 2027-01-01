//! Undoing a Change set (ADR 0012): its old values put back as a new
//! Change set, marked as undoing it, through the routes' own handlers, so
//! the access checks, revisions, validation, live events and Discogs pushes
//! are a `PUT`'s.
//!
//! - **The preview** ([`preview`]) lists each field it would put back,
//!   from what the object is now to what it was before the Change set. It
//!   leaves out, saying why, a field someone changed since (it is no longer
//!   what the Change set made it), an object deleted since, a Photo the
//!   Change set removed (its image isn't kept), the Discogs link (only
//!   linking again brings a token back), and the Grant of a User group
//!   deleted since.
//! - **A creation** is undone by deleting the object, only if nothing has
//!   changed it since, and as its `DELETE` allows.
//! - **A deletion** (#542) is undone by making the object again with its
//!   id and its final state, through its own create route
//!   ([`super::restore`]): a Release with its Media and Tracks (their ids
//!   too), a Copy with its Discs and conditions, a Collection with its
//!   household level and Grants. What can't come back is left out, saying
//!   so: a Photo's image (it isn't kept), a Collection's Discogs link and
//!   import filter (link it again), a Release's MusicBrainz IDs (pull it
//!   again). Everything the Change set deleted comes back, or nothing does:
//!   the preview refuses it, saying why, when one can't (a name taken
//!   since, what it is in or credits deleted since). They are made first,
//!   those others are in or credit first (libraries, Locations from the
//!   top, Artists, Collections, Releases, then Copies), and then the
//!   references the Change set cleared are put back as any field is,
//!   except those changed since. A restored Copy in a Discogs-linked
//!   Collection is pushed, as any new Copy is.
//! - **A Merge** (#741) is undone the same way, as what it is: the kept
//!   Artist's links and Variants it gained are put back first, then the
//!   merged Artist, which it deleted, is made again with its id, names,
//!   links and Variants, and then each credit it moved (Releases' and
//!   Tracks') is put back to name it again, its credited name as it was.
//!   Credits edited since are left out, saying so, and those Releases keep
//!   naming the kept Artist. Each Release whose credits move back is an
//!   edit of it, so its Holdings may then show "tags differ".
//! - **Who:** anyone who may edit every object the Change set changed; for
//!   a deleted one, as if it were there (a Copy by its Collection's access,
//!   a Collection by its owner or an Administrator, a Media library by an
//!   Administrator).

use std::collections::{BTreeMap, HashMap};

use axum::{
    extract::State,
    http::{HeaderMap, HeaderValue, header},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sqlx::PgPool;
use utoipa::ToSchema;

use super::{Action, Kind, Run, State as ObjectState, USER_GROUP_GRANT, read::FieldChange};
use crate::{
    AppState,
    access::{self, Access},
    auth::{Admin, User},
    error::ApiError,
    extract::{self, Path, Query},
    routes,
};

/// What undoing does to an object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum UndoAction {
    /// Its fields are put back.
    PutBack,
    /// It was made by the Change set, and is deleted.
    Delete,
    /// It was deleted by the Change set, and is made again with its id.
    Restore,
    /// Nothing: whatever it would put back is left out.
    Nothing,
}

/// Why something is left out of an undo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LeftOutReason {
    /// Someone has changed it since: it isn't what the Change set made it.
    ChangedSince,
    /// The object has been deleted since, or the User group whose Grant the
    /// field is.
    DeletedSince,
    /// The Change set deleted it, and a deletion can't be undone. (Not
    /// given since #542, which undoes them.)
    Deletion,
    /// The Change set deleted it, and it has been made again since.
    RestoredSince,
    /// The Change set removed a Photo, whose image isn't kept.
    ImageGone,
    /// It can't be put back by an edit (a Collection's Discogs link).
    NotUndoable,
}

/// A field (or a whole object) an undo leaves alone, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct LeftOut {
    /// The field; `null` for the whole object.
    pub field: Option<String>,
    pub reason: LeftOutReason,
    pub message: String,
}

/// What undoing a Change set does to one object.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct UndoObject {
    pub object: Kind,
    pub id: i64,
    pub label: String,
    pub action: UndoAction,
    /// Each field put back: `old` is what it is now, `new` what it becomes
    /// (what it was before the Change set). For `delete`, every field.
    pub fields: Vec<FieldChange>,
    pub left_out: Vec<LeftOut>,
}

/// What undoing the Change set `change_set_id` would do.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct UndoPreview {
    pub change_set_id: i64,
    /// Whether it can be undone now: you may edit everything it changed,
    /// and something is left to put back.
    pub possible: bool,
    /// Why not, when it can't be.
    pub refused: Option<String>,
    pub objects: Vec<UndoObject>,
}

/// What an undo did.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct Undone {
    /// The new Change set, which undoes the old one.
    pub change_set_id: i64,
    /// What it did, as the preview said.
    pub objects: Vec<UndoObject>,
}

/// An object as one Change set changed it: each field from what it was
/// before the first of its Changes to what it was after the last.
#[derive(Debug, Default)]
struct Touched {
    label: String,
    created: bool,
    deleted: bool,
    collection_ids: Vec<i64>,
    old: BTreeMap<String, Value>,
    new: BTreeMap<String, Value>,
    /// Its fields as it was when it was deleted.
    deleted_as: Option<Map<String, Value>>,
    /// What a field's User group was called when it changed.
    names: HashMap<String, String>,
}

/// The User groups that Grants in a Change set are for, and what those that
/// are still there are called now.
#[derive(Debug, Default)]
struct UserGroups(HashMap<i64, String>);

impl UserGroups {
    /// Those of `ids` that are still there.
    async fn among(db: &PgPool, ids: &[i64]) -> sqlx::Result<Self> {
        if ids.is_empty() {
            return Ok(Self::default());
        }
        let rows = sqlx::query!("SELECT id, name FROM user_groups WHERE id = ANY ($1)", ids)
            .fetch_all(db)
            .await?;
        Ok(Self(
            rows.into_iter().map(|row| (row.id, row.name)).collect(),
        ))
    }

    /// The name now of the User group whose Grant `field` is, if it is one
    /// and the group is there.
    fn name(&self, field: &str) -> Option<String> {
        self.0.get(&granted_user_group(field)?).cloned()
    }

    /// Whether `field` is the Grant of a User group that is gone.
    fn gone(&self, field: &str) -> bool {
        granted_user_group(field).is_some_and(|id| !self.0.contains_key(&id))
    }
}

/// The User group whose Grant `field` is, if it is one.
fn granted_user_group(field: &str) -> Option<i64> {
    let (part, id) = field.split_once(':')?;
    (part == USER_GROUP_GRANT).then(|| id.parse().ok())?
}

/// `field`, the Grant of a User group that has been deleted since, left out;
/// `name` is what it was called.
fn user_group_gone(field: &str, name: Option<&String>) -> LeftOut {
    LeftOut {
        field: Some(field.to_owned()),
        reason: LeftOutReason::DeletedSince,
        message: match name {
            Some(name) => format!("the User group {name} has been deleted since"),
            None => "the User group has been deleted since".to_owned(),
        },
    }
}

/// An undo worked out: what the preview shows, and for each object put
/// back, the fields as they are to be and the revision it is at.
/// Each object put back: as it is now, and the fields it is to have.
type Targets = HashMap<(Kind, i64), (ObjectState, Map<String, Value>)>;

struct Plan {
    preview: UndoPreview,
    targets: Targets,
    /// What to make again, in the order to make it, with the fields it
    /// takes.
    restores: Vec<(Kind, i64, Map<String, Value>)>,
}

fn left(field: Option<&str>, reason: LeftOutReason) -> LeftOut {
    let message = match reason {
        LeftOutReason::NotUndoable if field == Some(FOLLOWS) => {
            "an undo neither starts nor stops a Media library following another"
        }
        // A Release's (and its Tracks') MusicBrainz IDs: only a pull sets
        // them.
        LeftOutReason::NotUndoable if field.is_some_and(|field| field != "discogs_account") => {
            "MusicBrainz's IDs come only from MusicBrainz: pull the Release from it again"
        }
        LeftOutReason::ChangedSince => "it has been changed since",
        LeftOutReason::DeletedSince => "it has been deleted since",
        LeftOutReason::Deletion => "a deletion can't be undone",
        LeftOutReason::RestoredSince => "it has been restored since",
        LeftOutReason::ImageGone => "a removed Photo's image isn't kept",
        LeftOutReason::NotUndoable => "link the Collection to Discogs again in the web app",
    };
    LeftOut {
        field: field.map(str::to_owned),
        reason,
        message: message.to_owned(),
    }
}

/// A Release's fields in Changes recorded before its Labels were a list
/// (#857): the main label's two sides.
const LEGACY_LABEL_FIELDS: [&str; 2] = ["label", "catalogue_number"];

/// A Release's field in Changes recorded before its Genres were a list
/// (#858).
const LEGACY_GENRE_FIELD: &str = "genre";

/// Make the first of the Genres in `fields` `value`: replaced, added in
/// front, or removed when `value` is null.
fn set_main_genre(fields: &mut Map<String, Value>, value: &Value) {
    let genres = fields.entry("genres").or_insert_with(|| json!([]));
    if !genres.is_array() {
        *genres = json!([]);
    }
    let Value::Array(genres) = genres else {
        return;
    };
    if !genres.is_empty() {
        genres.remove(0);
    }
    if !value.is_null() {
        genres.insert(0, value.clone());
    }
}

/// `fields`, a whole Release from before 1.6, with its `label` and
/// `catalogue_number` as `labels` (the one entry they were, or none) and
/// its `genre` as `genres`.
fn legacy_labels(fields: &mut BTreeMap<String, Value>) {
    if !fields.contains_key("genres")
        && let Some(genre) = fields.remove(LEGACY_GENRE_FIELD)
    {
        let genres = if genre.is_null() {
            json!([])
        } else {
            json!([genre])
        };
        fields.insert("genres".to_owned(), genres);
    }
    if fields.contains_key("labels")
        || !LEGACY_LABEL_FIELDS
            .iter()
            .any(|field| fields.contains_key(*field))
    {
        return;
    }
    let label = fields.remove("label").unwrap_or(Value::Null);
    let number = fields.remove("catalogue_number").unwrap_or(Value::Null);
    let labels = if label.is_null() && number.is_null() {
        json!([])
    } else {
        json!([{"label": label, "catalogue_number": number}])
    };
    fields.insert("labels".to_owned(), labels);
}

/// `side` (`label` or `catalogue_number`) of a Release's first Label, in
/// its history's fields.
fn main_label_side(fields: &Map<String, Value>, side: &str) -> Value {
    fields
        .get("labels")
        .and_then(|labels| labels.get(0))
        .and_then(|main| main.get(side))
        .cloned()
        .unwrap_or(Value::Null)
}

/// Make `side` of the first Label in `fields` `value`: a new first entry
/// when there is none, and none when it is left with neither side.
fn set_main_label_side(fields: &mut Map<String, Value>, side: &str, value: &Value) {
    let labels = fields.entry("labels").or_insert_with(|| json!([]));
    if !labels.is_array() {
        *labels = json!([]);
    }
    let Value::Array(labels) = labels else {
        return;
    };
    if labels.is_empty() {
        if value.is_null() {
            return;
        }
        labels.push(json!({"label": null, "catalogue_number": null}));
    }
    labels[0][side] = value.clone();
    if labels[0]["label"].is_null() && labels[0]["catalogue_number"].is_null() {
        labels.remove(0);
    }
}

/// Work out undoing the Change set `id` for `user`. `NotFound` without it,
/// or when they may see none of it.
async fn plan(db: &PgPool, user: &User, id: i64) -> Result<Plan, ApiError> {
    sqlx::query_scalar!(
        r#"SELECT run AS "run: Run" FROM change_sets WHERE id = $1"#,
        id
    )
    .fetch_optional(db)
    .await?
    .ok_or(ApiError::NotFound)?;
    let rows = sqlx::query!(
        r#"
        SELECT object AS "object: Kind", object_id, action AS "action: Action", label,
               collection_ids, fields,
               ($3 OR cardinality(collection_ids) = 0
                OR EXISTS (SELECT 1 FROM unnest(collection_ids) AS k (id)
                           WHERE access_to_collection(k.id, $2, false) >= 'view'))
                   AS "visible!"
        FROM changes WHERE change_set_id = $1 ORDER BY id
        "#,
        id,
        user.id,
        user.is_admin,
    )
    .fetch_all(db)
    .await?;
    if !rows.iter().any(|row| row.visible) {
        return Err(ApiError::NotFound);
    }
    let hidden = rows.iter().any(|row| !row.visible);
    let mut order = Vec::new();
    let mut touched: HashMap<(Kind, i64), Touched> = HashMap::new();
    for row in rows.into_iter().filter(|row| row.visible) {
        let key = (row.object, row.object_id);
        let entry = touched.entry(key).or_insert_with(|| {
            order.push(key);
            Touched {
                created: row.action == Action::Created,
                ..Touched::default()
            }
        });
        entry.label = row.label;
        entry.deleted = row.action == Action::Deleted;
        if entry.deleted
            && let Value::Object(fields) = &row.fields
        {
            entry.deleted_as = Some(
                fields
                    .iter()
                    .filter(|(_, pair)| !pair["old"].is_null())
                    .map(|(field, pair)| (field.clone(), pair["old"].clone()))
                    .collect(),
            );
        }
        entry.collection_ids.extend(row.collection_ids);
        if let Value::Object(fields) = row.fields {
            for (field, pair) in fields {
                if let Some(name) = pair["name"].as_str() {
                    entry.names.insert(field.clone(), name.to_owned());
                }
                entry
                    .old
                    .entry(field.clone())
                    .or_insert_with(|| pair["old"].clone());
                entry.new.insert(field, pair["new"].clone());
            }
        }
    }
    // A Release created or deleted before 1.6 had one label at most, so its
    // `label` and `catalogue_number` are the whole of its Labels (#857).
    for ((kind, _), entry) in touched.iter_mut() {
        if *kind != Kind::Release {
            continue;
        }
        if entry.created {
            legacy_labels(&mut entry.new);
        }
        if let Some(state) = &mut entry.deleted_as {
            let mut fields: BTreeMap<String, Value> = std::mem::take(state).into_iter().collect();
            legacy_labels(&mut fields);
            *state = fields.into_iter().collect();
        }
    }

    let mut now: HashMap<(Kind, i64), ObjectState> = HashMap::new();
    let mut conn = db.acquire().await?;
    for kind in Kind::ALL {
        let ids: Vec<i64> = order
            .iter()
            .filter(|(k, _)| *k == kind)
            .map(|(_, id)| *id)
            .collect();
        for (id, state) in super::states(&mut conn, kind, &ids).await? {
            now.insert((kind, id), state);
        }
    }
    drop(conn);

    let mut granted: Vec<i64> = touched
        .values()
        .flat_map(|touched| touched.old.keys().chain(touched.new.keys()))
        .chain(now.values().flat_map(|state| state.fields.keys()))
        .filter_map(|field| granted_user_group(field))
        .collect();
    granted.sort_unstable();
    granted.dedup();
    let user_groups = UserGroups::among(db, &granted).await?;

    // What the Change set deleted, and so what may be made again with it.
    let deleted: Vec<(Kind, i64)> = order
        .iter()
        .filter(|key| {
            let touched = &touched[key];
            touched.deleted && !touched.created && !now.contains_key(key)
        })
        .copied()
        .collect();
    let mut objects = Vec::new();
    let mut targets = HashMap::new();
    let mut restores = Vec::new();
    let mut cant_restore = Vec::new();
    let mut may_edit = !hidden;
    for key in &order {
        let (kind, object_id) = *key;
        let touched = &touched[key];
        let current = now.get(key);
        let mut object = UndoObject {
            object: kind,
            id: object_id,
            label: current.map_or_else(|| touched.label.clone(), |state| state.label.clone()),
            action: UndoAction::Nothing,
            fields: Vec::new(),
            left_out: Vec::new(),
        };
        match current {
            _ if touched.deleted && touched.created => {}
            Some(_) if touched.deleted => object
                .left_out
                .push(left(None, LeftOutReason::RestoredSince)),
            None if touched.deleted => {
                let state = touched.deleted_as.clone().unwrap_or_default();
                let (mut fields, mut left_out) = restored_fields(kind, &state);
                fields.retain(|field, _| {
                    let gone = user_groups.gone(field);
                    if gone {
                        left_out.push(user_group_gone(field, touched.names.get(field)));
                    }
                    !gone
                });
                object.action = UndoAction::Restore;
                object.fields = fields
                    .iter()
                    .map(|(field, value)| FieldChange {
                        field: field.clone(),
                        old: Value::Null,
                        new: value.clone(),
                        name: user_groups.name(field),
                    })
                    .collect();
                object.left_out = left_out;
                may_edit &= may_restore(db, user, kind, &fields).await?;
                restores.push((kind, object_id, fields));
            }
            None => object
                .left_out
                .push(left(None, LeftOutReason::DeletedSince)),
            Some(current) if touched.created => {
                let unchanged = touched.new.iter().all(|(field, value)| {
                    current.fields.get(field).unwrap_or(&Value::Null) == value
                }) && current
                    .fields
                    .iter()
                    .all(|(field, value)| touched.new.get(field).unwrap_or(&Value::Null) == value);
                let follows = kind == Kind::MediaLibrary
                    && current.fields.get(FOLLOWS).is_some_and(|it| !it.is_null());
                if follows {
                    // Deleting it would stop it following.
                    object
                        .left_out
                        .push(left(Some(FOLLOWS), LeftOutReason::NotUndoable));
                } else if unchanged {
                    object.action = UndoAction::Delete;
                    object.fields = current
                        .fields
                        .iter()
                        .map(|(field, value)| FieldChange {
                            field: field.clone(),
                            old: value.clone(),
                            new: Value::Null,
                            name: user_groups.name(field),
                        })
                        .collect();
                    may_edit &= may_change(db, user, kind, current).await?;
                } else {
                    object
                        .left_out
                        .push(left(None, LeftOutReason::ChangedSince));
                }
            }
            Some(current) => {
                let mut target = current.fields.clone();
                for (field, was) in &touched.old {
                    let made = &touched.new[field];
                    // A Change from before 1.6 has the main label's two
                    // sides; they are the first entry's now (#857).
                    let legacy = kind == Kind::Release && LEGACY_LABEL_FIELDS.contains(&&**field);
                    // And its one genre, the first of its Genres (#858).
                    let legacy_genre = kind == Kind::Release && field == LEGACY_GENRE_FIELD;
                    let is = &if legacy {
                        main_label_side(&current.fields, field)
                    } else if legacy_genre {
                        current
                            .fields
                            .get("genres")
                            .and_then(|genres| genres.get(0))
                            .cloned()
                            .unwrap_or(Value::Null)
                    } else {
                        current.fields.get(field).cloned().unwrap_or(Value::Null)
                    };
                    if was == made {
                        continue;
                    }
                    let mut was = was.clone();
                    if kind == Kind::Release && field == RELEASE_GROUP_ID {
                        object
                            .left_out
                            .push(left(Some(field), LeftOutReason::NotUndoable));
                        continue;
                    }
                    if kind == Kind::MediaLibrary && field == FOLLOWS && !same_source(&was, made) {
                        object
                            .left_out
                            .push(left(Some(field), LeftOutReason::NotUndoable));
                        continue;
                    }
                    if user_groups.gone(field) {
                        object
                            .left_out
                            .push(user_group_gone(field, touched.names.get(field)));
                        continue;
                    }
                    if is != made {
                        object
                            .left_out
                            .push(left(Some(field), LeftOutReason::ChangedSince));
                        continue;
                    }
                    if kind == Kind::Release && field.starts_with("track:") {
                        // Put back, a Track keeps the IDs it has: no edit
                        // sets them.
                        keep_musicbrainz_ids(&mut was, is);
                        if was == *is {
                            object
                                .left_out
                                .push(left(Some(field), LeftOutReason::NotUndoable));
                            continue;
                        }
                    }
                    let was = &was;
                    if kind == Kind::Copy
                        && field.starts_with("photo:")
                        && !was.is_null()
                        && made.is_null()
                    {
                        object
                            .left_out
                            .push(left(Some(field), LeftOutReason::ImageGone));
                        continue;
                    }
                    if kind == Kind::Collection
                        && (field == "discogs_account"
                            || (field == "import_filter" && (was.is_null() || is.is_null())))
                    {
                        object
                            .left_out
                            .push(left(Some(field), LeftOutReason::NotUndoable));
                        continue;
                    }
                    object.fields.push(FieldChange {
                        field: field.clone(),
                        old: is.clone(),
                        new: was.clone(),
                        name: user_groups.name(field),
                    });
                    if legacy {
                        set_main_label_side(&mut target, field, was);
                    } else if legacy_genre {
                        set_main_genre(&mut target, was);
                    } else if was.is_null()
                        && !(matches!(kind, Kind::Release | Kind::Artist) && !field.contains(':'))
                    {
                        // A Release's or an Artist's own field goes back as
                        // `null`: left out, the newer ones keep what they
                        // have (#859, #867).
                        target.remove(field);
                    } else {
                        target.insert(field.clone(), was.clone());
                    }
                }
                if !object.fields.is_empty() {
                    object.action = UndoAction::PutBack;
                    may_edit &= may_change(db, user, kind, current).await?;
                    if kind == Kind::Collection
                        && object.fields.iter().any(|f| {
                            f.field == "household_access"
                                || f.field.starts_with("grant:")
                                || granted_user_group(&f.field).is_some()
                        })
                    {
                        let owner = current.fields["owner_id"].as_i64().unwrap_or_default();
                        may_edit &= access::may_share(user, owner);
                    }
                    targets.insert(*key, (current.clone(), target));
                }
            }
        }
        object.fields.sort_by(|a, b| {
            super::read::field_order(&a.field).cmp(&super::read::field_order(&b.field))
        });
        objects.push(object);
    }
    // Whether each can be made again, once what the undo puts back first
    // (a kept Artist giving back the links a Merge gave it) is back.
    for (kind, object_id, fields) in &restores {
        if let Some(why) = refusal(db, *kind, fields, &deleted, &targets).await? {
            let label = &touched[&(*kind, *object_id)].label;
            cant_restore.push(format!("{label} can't be restored: {why}"));
        }
    }
    let anything = objects
        .iter()
        .any(|object| object.action != UndoAction::Nothing);
    let refused = if !cant_restore.is_empty() {
        Some(cant_restore.join("; "))
    } else if !may_edit {
        Some("it changed something you may not change".to_owned())
    } else if !anything {
        Some("nothing it changed can be put back".to_owned())
    } else {
        None
    };
    Ok(Plan {
        preview: UndoPreview {
            change_set_id: id,
            possible: refused.is_none(),
            refused,
            objects,
        },
        targets,
        restores: in_order(restores),
    })
}

/// The objects to make again, in the order they can be made: what others
/// are in or credit first, and a Location's parent before it.
fn in_order(
    mut restores: Vec<(Kind, i64, Map<String, Value>)>,
) -> Vec<(Kind, i64, Map<String, Value>)> {
    let rank = |kind: Kind| match kind {
        Kind::MediaLibrary => 0,
        Kind::Location => 1,
        Kind::Artist => 2,
        Kind::Collection => 3,
        Kind::Release => 4,
        Kind::Copy => 5,
    };
    // A Location's depth among those restored: its parent's, plus one.
    let parents: HashMap<i64, Option<i64>> = restores
        .iter()
        .filter(|(kind, _, _)| *kind == Kind::Location)
        .map(|(_, id, fields)| (*id, fields.get("parent_id").and_then(Value::as_i64)))
        .collect();
    let depth = |mut id: i64| {
        let mut depth = 0;
        while let Some(Some(parent)) = parents.get(&id) {
            depth += 1;
            id = *parent;
            if depth > parents.len() {
                break;
            }
        }
        depth
    };
    restores.sort_by_key(|(kind, id, _)| {
        (
            rank(*kind),
            if *kind == Kind::Location {
                depth(*id)
            } else {
                0
            },
            *id,
        )
    });
    restores
}

/// The fields a deleted object of `kind` is made again with, from `state`,
/// its fields when it was deleted; and what of it is left out, and why.
fn restored_fields(kind: Kind, state: &Map<String, Value>) -> (Map<String, Value>, Vec<LeftOut>) {
    let mut fields = Map::new();
    let mut left_out = Vec::new();
    for (field, value) in state {
        let not = match kind {
            Kind::Copy if field.starts_with("photo:") => Some(LeftOutReason::ImageGone),
            Kind::Collection if field == "discogs_account" || field == "import_filter" => {
                Some(LeftOutReason::NotUndoable)
            }
            Kind::Release if field == RELEASE_GROUP_ID => Some(LeftOutReason::NotUndoable),
            // It comes back as an ordinary library: an undo never makes one
            // follow another.
            Kind::MediaLibrary if field == FOLLOWS && !value.is_null() => {
                Some(LeftOutReason::NotUndoable)
            }
            _ => None,
        };
        match not {
            Some(reason) => left_out.push(left(Some(field), reason)),
            None => {
                fields.insert(field.clone(), value.clone());
            }
        }
    }
    // A Track made again has no MusicBrainz IDs: only a pull sets them.
    if kind == Kind::Release {
        let mut ids = false;
        for (field, value) in fields.iter_mut() {
            if field.starts_with("track:")
                && let Some(track) = value.as_object_mut()
            {
                for key in TRACK_IDS {
                    ids |= track.remove(key).is_some_and(|id| !id.is_null());
                }
            }
        }
        if ids {
            left_out.push(left(
                Some("musicbrainz_recording_id"),
                LeftOutReason::NotUndoable,
            ));
        }
    }
    (fields, left_out)
}

/// Whether `id` of `kind` is there now, or is being made again by the same
/// undo (`restoring`).
async fn there(db: &PgPool, kind: Kind, id: i64, restoring: &[(Kind, i64)]) -> sqlx::Result<bool> {
    if restoring.contains(&(kind, id)) {
        return Ok(true);
    }
    let mut conn = db.acquire().await?;
    Ok(!super::states(&mut conn, kind, &[id]).await?.is_empty())
}

/// Why the deleted object of `kind` with `fields` can't be made again now,
/// if it can't: what it is in, belongs to or credits has been deleted since
/// (and isn't being made again with it), or a name or link it had is
/// another's now. The create route has the last word.
async fn refusal(
    db: &PgPool,
    kind: Kind,
    fields: &Map<String, Value>,
    restoring: &[(Kind, i64)],
    putting_back: &Targets,
) -> Result<Option<String>, ApiError> {
    let id_of = |field: &str| fields.get(field).and_then(Value::as_i64);
    let text = |field: &str| fields.get(field).and_then(Value::as_str).map(str::to_owned);
    match kind {
        Kind::Location => {
            let parent = id_of("parent_id");
            if let Some(parent) = parent
                && !there(db, Kind::Location, parent, restoring).await?
            {
                return Ok(Some("the Location it was in has been deleted".to_owned()));
            }
            let taken = sqlx::query_scalar!(
                r#"SELECT EXISTS (SELECT 1 FROM locations
                                  WHERE parent_id IS NOT DISTINCT FROM $1
                                    AND lower(name) = lower($2)) AS "taken!""#,
                parent,
                text("name").unwrap_or_default(),
            )
            .fetch_one(db)
            .await?;
            if taken {
                return Ok(Some("another Location there has its name now".to_owned()));
            }
        }
        Kind::Collection => {
            let owner = id_of("owner_id").unwrap_or_default();
            let owner_there = sqlx::query_scalar!(
                r#"SELECT EXISTS (SELECT 1 FROM users WHERE id = $1) AS "there!""#,
                owner
            )
            .fetch_one(db)
            .await?;
            if !owner_there {
                return Ok(Some("its owner has been removed".to_owned()));
            }
            let taken = sqlx::query_scalar!(
                r#"SELECT EXISTS (SELECT 1 FROM collections
                                  WHERE owner_id = $1 AND lower(name) = lower($2)) AS "taken!""#,
                owner,
                text("name").unwrap_or_default(),
            )
            .fetch_one(db)
            .await?;
            if taken {
                return Ok(Some(
                    "its owner has another Collection of its name now".to_owned(),
                ));
            }
        }
        Kind::MediaLibrary => {
            let taken = sqlx::query_scalar!(
                r#"SELECT EXISTS (SELECT 1 FROM media_libraries WHERE lower(name) = lower($1))
                       AS "taken!""#,
                text("name").unwrap_or_default(),
            )
            .fetch_one(db)
            .await?;
            if taken {
                return Ok(Some("another Media library has its name now".to_owned()));
            }
            let agent = id_of("agent_id").unwrap_or_default();
            let agent_there = sqlx::query_scalar!(
                r#"SELECT EXISTS (SELECT 1 FROM agents WHERE id = $1) AS "there!""#,
                agent
            )
            .fetch_one(db)
            .await?;
            if !agent_there {
                return Ok(Some("its Agent has been deleted".to_owned()));
            }
        }
        Kind::Artist => {
            for (field, column) in [("musicbrainz_id", "MusicBrainz"), ("discogs_id", "Discogs")] {
                let Some(value) = fields.get(field).filter(|value| !value.is_null()) else {
                    continue;
                };
                let holders = sqlx::query_scalar!(
                    "SELECT id FROM artists WHERE musicbrainz_id::text = $1 OR discogs_id::text = $1",
                    value
                        .as_str()
                        .map_or_else(|| value.to_string(), str::to_owned),
                )
                .fetch_all(db)
                .await?;
                // One that this undo puts back without it gives it up first
                // (a Merge's kept Artist).
                let keeps = holders.iter().any(|holder| {
                    putting_back
                        .get(&(Kind::Artist, *holder))
                        .is_none_or(|(_, target)| target.get(field) == Some(value))
                });
                if keeps {
                    return Ok(Some(format!("another Artist has its {column} ID now")));
                }
            }
        }
        Kind::Release => {
            for (field, column) in [("musicbrainz_id", "MusicBrainz"), ("discogs_id", "Discogs")] {
                let Some(value) = fields.get(field).filter(|value| !value.is_null()) else {
                    continue;
                };
                let taken = sqlx::query_scalar!(
                    r#"SELECT EXISTS (SELECT 1 FROM releases
                                      WHERE musicbrainz_id::text = $1 OR discogs_id::text = $1)
                           AS "taken!""#,
                    value
                        .as_str()
                        .map_or_else(|| value.to_string(), str::to_owned),
                )
                .fetch_one(db)
                .await?;
                if taken {
                    return Ok(Some(format!(
                        "another Release is linked to its {column} release now"
                    )));
                }
            }
            for artist in credited(fields) {
                if !there(db, Kind::Artist, artist, restoring).await? {
                    return Ok(Some(format!(
                        "Artist {artist}, whom it credits, has been deleted"
                    )));
                }
            }
        }
        Kind::Copy => {
            for (field, of, what) in [
                ("release_id", Kind::Release, "its Release"),
                ("collection_id", Kind::Collection, "its Collection"),
                ("location_id", Kind::Location, "its Location"),
            ] {
                if let Some(id) = id_of(field)
                    && !there(db, of, id, restoring).await?
                {
                    return Ok(Some(format!("{what} has been deleted")));
                }
            }
        }
    }
    Ok(None)
}

/// The Artists a Release's fields credit, on it and on its Tracks.
fn credited(fields: &Map<String, Value>) -> Vec<i64> {
    let mut artists = Vec::new();
    let mut add = |credit: Option<&Value>| {
        for entry in credit
            .and_then(|credit| credit["entries"].as_array())
            .into_iter()
            .flatten()
        {
            if let Some(artist) = entry["artist_id"].as_i64()
                && !artists.contains(&artist)
            {
                artists.push(artist);
            }
        }
    };
    add(fields.get("artist_credit"));
    for (field, value) in fields {
        if field.starts_with("track:") {
            add(value.get("artist_credit"));
        }
    }
    artists
}

/// Whether `user` may make again the deleted object of `kind` with
/// `fields`: as if it were there ([`may_change`]), a Collection by its
/// owner or an Administrator.
async fn may_restore(
    db: &PgPool,
    user: &User,
    kind: Kind,
    fields: &Map<String, Value>,
) -> sqlx::Result<bool> {
    Ok(match kind {
        Kind::MediaLibrary => user.is_admin,
        Kind::Collection => {
            user.is_admin || fields.get("owner_id").and_then(Value::as_i64) == Some(user.id)
        }
        Kind::Copy => match fields.get("collection_id").and_then(Value::as_i64) {
            Some(collection) => {
                let level = sqlx::query_scalar!(
                    r#"SELECT access_to_collection($1, $2, $3) AS "access: Access""#,
                    collection,
                    user.id,
                    user.is_admin,
                )
                .fetch_one(db)
                .await?;
                // A Collection made again with it: its owner's, as above.
                level.is_some_and(|level| access::permits(level, access::Action::Edit))
                    || !there(db, Kind::Collection, collection, &[]).await?
            }
            None => false,
        },
        _ => true,
    })
}

/// Whether `user` may change or delete the object `state` of `kind` is: a
/// Copy's or a Collection's by the Collection's access, a Media library
/// only as an Administrator, anything else as any User.
async fn may_change(
    db: &PgPool,
    user: &User,
    kind: Kind,
    state: &ObjectState,
) -> sqlx::Result<bool> {
    Ok(match kind {
        Kind::MediaLibrary => user.is_admin,
        Kind::Copy | Kind::Collection => {
            let mut all = true;
            for collection in &state.collection_ids {
                let level = sqlx::query_scalar!(
                    r#"SELECT access_to_collection($1, $2, $3) AS "access: Access""#,
                    collection,
                    user.id,
                    user.is_admin,
                )
                .fetch_one(db)
                .await?;
                all &= level.is_some_and(|level| access::permits(level, access::Action::Edit));
            }
            all
        }
        _ => true,
    })
}

/// What undoing the Change set `id` would do, for `user`.
pub async fn preview(db: &PgPool, user: &User, id: i64) -> Result<UndoPreview, ApiError> {
    Ok(plan(db, user, id).await?.preview)
}

/// Undo the Change set `id` as `user`: `Conflict` when the preview says it
/// can't be (`Forbidden` when they may not change everything it changed),
/// or anything a route refuses.
pub async fn undo(state: &AppState, user: &User, id: i64) -> Result<Undone, ApiError> {
    let plan = plan(&state.db, user, id).await?;
    if let Some(refused) = &plan.preview.refused {
        let message = format!("Change set {id} can't be undone: {refused}");
        return Err(if refused.contains("may not") {
            ApiError::Forbidden(message)
        } else {
            ApiError::Conflict(message)
        });
    }
    super::set_undoes(id);
    let author = super::current();
    // An Artist's put-back first: a Merge's kept Artist gives back the
    // links the merged one is made again with.
    for object in plan
        .preview
        .objects
        .iter()
        .filter(|object| object.object == Kind::Artist && object.action == UndoAction::PutBack)
    {
        let (current, target) = &plan.targets[&(object.object, object.id)];
        put_back(state, user, object, current, target).await?;
    }
    for (kind, object_id, fields) in &plan.restores {
        restore(state, user, *kind, *object_id, fields).await?;
    }
    for object in &plan.preview.objects {
        let key = (object.object, object.id);
        if object.object == Kind::Artist && object.action == UndoAction::PutBack {
            continue;
        }
        match object.action {
            UndoAction::Nothing | UndoAction::Restore => {}
            UndoAction::Delete => delete(state, user, object.object, object.id).await?,
            UndoAction::PutBack => {
                let (current, target) = &plan.targets[&key];
                put_back(state, user, object, current, target).await?;
            }
        }
    }
    let change_set_id =
        sqlx::query_scalar!("SELECT id FROM change_sets WHERE key = $1", author.key)
            .fetch_optional(&state.db)
            .await?
            .ok_or_else(|| {
                ApiError::Conflict(format!("undoing Change set {id} changed nothing"))
            })?;
    tracing::info!(
        change_set = id,
        undone_by = change_set_id,
        user = user.id,
        "undid a Change set"
    );
    // The Suggested links it linked wait in the queue again (#753).
    if crate::suggested_links::link::restore_unlinked(&state.db, id).await? > 0 {
        state
            .events
            .publish(crate::events::LiveEvent::SuggestedLinksChanged {});
    }
    Ok(Undone {
        change_set_id,
        objects: plan.preview.objects,
    })
}

/// `If-Match` for `revision`.
fn if_match(revision: Option<i64>) -> HeaderMap {
    let mut headers = HeaderMap::new();
    if let Some(revision) = revision
        && let Ok(value) = HeaderValue::from_str(&format!("\"{revision}\""))
    {
        headers.insert(header::IF_MATCH, value);
    }
    headers
}

/// `value` as `T`, the route's input: a mismatch is the server's own
/// mistake.
fn input<T: for<'de> Deserialize<'de>>(value: Value) -> Result<T, ApiError> {
    serde_json::from_value(value).map_err(|error| {
        ApiError::Internal(anyhow::anyhow!(
            "an undo built a body its route doesn't take: {error}"
        ))
    })
}

/// The parts of `fields` named `prefix:<n>`, by `n`.
fn parts<'a>(fields: &'a Map<String, Value>, prefix: &str) -> Vec<(i64, &'a Value)> {
    let mut parts: Vec<(i64, &Value)> = fields
        .iter()
        .filter_map(|(field, value)| {
            let (part, number) = field.split_once(':')?;
            (part == prefix).then(|| Some((number.parse().ok()?, value)))?
        })
        .collect();
    parts.sort_by_key(|(n, _)| *n);
    parts
}

/// A Collection's Users' Grants as its sharing's `PUT` takes them, from its
/// history's fields.
fn grants(fields: &Map<String, Value>) -> Vec<Value> {
    parts(fields, "grant")
        .into_iter()
        .map(|(user_id, access)| json!({"user_id": user_id, "access": access}))
        .collect()
}

/// Its User groups' Grants, likewise.
fn user_group_grants(fields: &Map<String, Value>) -> Vec<Value> {
    parts(fields, USER_GROUP_GRANT)
        .into_iter()
        .map(|(id, access)| json!({"user_group_id": id, "access": access}))
        .collect()
}

/// A Copy's Discs as its `PUT` and `POST` take them, from its history's
/// fields: each `disc:<medium>` (its grade, or "missing") and each
/// `pressing:<medium>` (its Pressing details, #865). A Disc's Pressing
/// details left out of a `PUT` stay, so those `now` has and `fields` hasn't
/// go back as `null`.
fn copy_discs(fields: &Map<String, Value>, now: Option<&Map<String, Value>>) -> Vec<Value> {
    let mut discs: std::collections::BTreeMap<i64, Map<String, Value>> = Default::default();
    fn disc(
        discs: &mut std::collections::BTreeMap<i64, Map<String, Value>>,
        medium_id: i64,
    ) -> &mut Map<String, Value> {
        discs.entry(medium_id).or_insert_with(|| {
            let mut disc = Map::new();
            disc.insert("medium_id".to_owned(), json!(medium_id));
            disc
        })
    }
    for (medium_id, condition) in parts(fields, "disc") {
        match condition.as_str() {
            Some(MISSING) => disc(&mut discs, medium_id).insert("missing".to_owned(), json!(true)),
            _ => {
                disc(&mut discs, medium_id).insert("media_condition".to_owned(), condition.clone())
            }
        };
    }
    for (medium_id, _) in now.map(|now| parts(now, "pressing")).unwrap_or_default() {
        for side in PRESSING_FIELDS {
            disc(&mut discs, medium_id).insert(side.to_owned(), Value::Null);
        }
    }
    for (medium_id, pressing) in parts(fields, "pressing") {
        for side in PRESSING_FIELDS {
            disc(&mut discs, medium_id).insert(
                side.to_owned(),
                pressing.get(side).cloned().unwrap_or(Value::Null),
            );
        }
    }
    discs.into_values().map(Value::Object).collect()
}

/// A Disc's Pressing details' fields.
const PRESSING_FIELDS: [&str; 3] = ["matrix", "mastering_sid", "mould_sid"];

/// `fields` without its parts (`medium:3`), and without `skip`.
fn own(fields: &Map<String, Value>, skip: &[&str]) -> Map<String, Value> {
    fields
        .iter()
        .filter(|(field, _)| !field.contains(':') && !skip.contains(&field.as_str()))
        .map(|(field, value)| (field.clone(), value.clone()))
        .collect()
}

/// A missing Disc's field, in place of a grade (#506).
const MISSING: &str = "missing";

/// What a Media library follows, among its fields (#1170).
const FOLLOWS: &str = "follows";

/// Whether a library follows the same one in the same way in both, so that
/// only its settings changed (#1175).
fn same_source(was: &Value, made: &Value) -> bool {
    ["kind", "source_media_library_id"]
        .iter()
        .all(|key| !was[key].is_null() && was[key] == made[key])
}

/// A Release's MusicBrainz release group ID, among its fields.
const RELEASE_GROUP_ID: &str = "musicbrainz_release_group_id";

/// A Track's MusicBrainz IDs, among its fields.
const TRACK_IDS: [&str; 2] = ["musicbrainz_recording_id", "musicbrainz_track_id"];

/// `was`, a Track's fields to put back, with the MusicBrainz IDs it `is`
/// has now (none, when it is gone), since no edit can set them.
fn keep_musicbrainz_ids(was: &mut Value, is: &Value) {
    let Some(was) = was.as_object_mut() else {
        return;
    };
    for key in TRACK_IDS {
        match is.get(key) {
            Some(id) => was.insert(key.to_owned(), id.clone()),
            None => was.remove(key),
        };
    }
}

/// A Release's `PUT` body from its fields: its Media with their Tracks.
/// Media and Tracks it has now keep their ids; one put back is new. (Its
/// MusicBrainz IDs go too, and the `PUT` ignores them.)
fn release_body(fields: &Map<String, Value>, current: &Map<String, Value>) -> Value {
    let mut body = own(fields, &[]);
    let tracks = parts(fields, "track");
    let media: Vec<Value> = parts(fields, "medium")
        .into_iter()
        .map(|(medium_id, medium)| {
            let mut medium = medium.clone();
            if current.contains_key(&format!("medium:{medium_id}")) {
                medium["id"] = json!(medium_id);
            }
            medium["tracks"] = Value::Array(
                tracks
                    .iter()
                    .filter(|(_, track)| track["medium_id"].as_i64() == Some(medium_id))
                    .map(|(track_id, track)| {
                        let mut track = (*track).clone();
                        if let Some(track) = track.as_object_mut() {
                            track.remove("medium_id");
                        }
                        if current.contains_key(&format!("track:{track_id}")) {
                            track["id"] = json!(track_id);
                        }
                        track
                    })
                    .collect(),
            );
            medium
        })
        .collect();
    body.insert("media".to_owned(), Value::Array(media));
    Value::Object(body)
}

/// Put `object`'s fields back to `target`, through its routes.
async fn put_back(
    state: &AppState,
    user: &User,
    object: &UndoObject,
    current: &ObjectState,
    target: &Map<String, Value>,
) -> Result<(), ApiError> {
    let id = object.id;
    let revision = Some(current.revision);
    let changed = |prefix: &str| {
        object
            .fields
            .iter()
            .any(|field| field.field == prefix || field.field.starts_with(&format!("{prefix}:")))
    };
    let st = || State(state.clone());
    match object.object {
        Kind::Release => {
            let body = release_body(target, &current.fields);
            let _ = routes::releases::replace_release(
                user.clone(),
                st(),
                Path(id),
                if_match(revision),
                extract::Json(input(body)?),
            )
            .await?;
        }
        Kind::Artist => {
            let _ = routes::artists::replace_artist(
                user.clone(),
                st(),
                Path(id),
                if_match(revision),
                extract::Json(input(Value::Object(target.clone()))?),
            )
            .await?;
        }
        Kind::Location => {
            let _ = routes::locations::replace_location(
                user.clone(),
                st(),
                Path(id),
                if_match(revision),
                extract::Json(input(Value::Object(target.clone()))?),
            )
            .await?;
        }
        Kind::MediaLibrary => {
            let admin = if user.is_admin {
                Admin(user.clone())
            } else {
                return Err(ApiError::Forbidden(crate::auth::ADMIN_ONLY.to_owned()));
            };
            let _ = routes::media_libraries::replace_media_library(
                admin,
                st(),
                Path(id),
                if_match(revision),
                extract::Json(input(Value::Object(target.clone()))?),
            )
            .await?;
        }
        Kind::Copy => {
            let copy_fields = object
                .fields
                .iter()
                .any(|field| !field.field.starts_with("photo:"));
            if copy_fields {
                let mut body = own(target, &["release_id"]);
                body.insert(
                    "discs".to_owned(),
                    Value::Array(copy_discs(target, Some(&current.fields))),
                );
                let _ = routes::copies::replace_copy(
                    user.clone(),
                    st(),
                    Path(id),
                    if_match(revision),
                    Query(routes::copies::ReplaceCopyParams { discogs_move: true }),
                    extract::Json(input(Value::Object(body))?),
                )
                .await?;
            }
            for field in object
                .fields
                .iter()
                .filter(|f| f.field.starts_with("photo:"))
            {
                let Some(photo_id) = field.field["photo:".len()..].parse::<i64>().ok() else {
                    continue;
                };
                if field.new.is_null() {
                    routes::copy_photos::delete_copy_photo(
                        user.clone(),
                        st(),
                        Path((id, photo_id)),
                    )
                    .await?;
                } else {
                    let _ = routes::copy_photos::change_copy_photo(
                        user.clone(),
                        st(),
                        Path((id, photo_id)),
                        extract::Json(input(field.new.clone())?),
                    )
                    .await?;
                }
            }
        }
        Kind::Collection => {
            let mut revision = revision;
            if changed("name") || changed("owner_id") || changed("default_media_library_id") {
                let body = json!({
                    "name": target["name"],
                    "owner_id": target["owner_id"],
                    "default_media_library_id": target["default_media_library_id"],
                });
                let _ = routes::collections::replace_collection(
                    user.clone(),
                    st(),
                    Path(id),
                    if_match(revision),
                    extract::Json(input(body)?),
                )
                .await?;
                revision = None;
            }
            if changed("household_access") || changed("grant") || changed(USER_GROUP_GRANT) {
                let mut body = json!({
                    "household_access": target["household_access"],
                    "grants": grants(target),
                });
                // Left out, the User groups keep theirs.
                if changed(USER_GROUP_GRANT) {
                    body["user_group_grants"] = json!(user_group_grants(target));
                }
                let _ = routes::collections::replace_collection_sharing(
                    user.clone(),
                    st(),
                    Path(id),
                    if_match(revision),
                    extract::Json(input(body)?),
                )
                .await?;
            }
            if changed("import_filter") {
                let _ = routes::discogs_accounts::set_discogs_import_filter(
                    user.clone(),
                    st(),
                    Path(id),
                    HeaderMap::new(),
                    extract::Json(input(target["import_filter"].clone())?),
                )
                .await?;
            }
        }
    }
    Ok(())
}

/// Make the deleted object `kind`'s `id` again with `fields`, through its
/// create route, keeping its id ([`super::restore`]).
async fn restore(
    state: &AppState,
    user: &User,
    kind: Kind,
    id: i64,
    fields: &Map<String, Value>,
) -> Result<(), ApiError> {
    use super::restore::{Restoring, scope};

    let st = || State(state.clone());
    let mut restoring = Restoring {
        object: Some((kind, id)),
        ..Restoring::default()
    };
    let taken = |error: ApiError| match error {
        ApiError::Conflict(why) | ApiError::BadRequest(why) | ApiError::Unprocessable(why) => {
            ApiError::Conflict(format!("{} {id} can't be restored: {why}", kind.name()))
        }
        error => error,
    };
    match kind {
        Kind::Artist => {
            let body = input(Value::Object(fields.clone()))?;
            let _ = scope(
                restoring,
                routes::artists::create_artist(user.clone(), st(), extract::Json(body)),
            )
            .await
            .map_err(taken)?;
        }
        Kind::Location => {
            let body = input(Value::Object(fields.clone()))?;
            let _ = scope(
                restoring,
                routes::locations::create_location(user.clone(), st(), extract::Json(body)),
            )
            .await
            .map_err(taken)?;
        }
        Kind::MediaLibrary => {
            if !user.is_admin {
                return Err(ApiError::Forbidden(crate::auth::ADMIN_ONLY.to_owned()));
            }
            let body = input(Value::Object(fields.clone()))?;
            let _ = scope(
                restoring,
                routes::media_libraries::create_media_library(
                    Admin(user.clone()),
                    st(),
                    extract::Json(body),
                ),
            )
            .await
            .map_err(taken)?;
        }
        Kind::Collection => {
            let body = json!({
                "name": fields.get("name"),
                "owner_id": fields.get("owner_id"),
                "default_media_library_id": fields.get("default_media_library_id"),
            });
            let _ = scope(
                restoring,
                routes::collections::create_collection(
                    user.clone(),
                    st(),
                    extract::Json(input(body)?),
                ),
            )
            .await
            .map_err(taken)?;
            let household = fields
                .get("household_access")
                .cloned()
                .unwrap_or(Value::Null);
            // Made again it is everyone's to change, as any new one is, so
            // the household level goes back before the User groups' Grants:
            // a group deleted just now has only those refused.
            let mut body = json!({"household_access": household, "grants": grants(fields)});
            let mut bodies = Vec::new();
            if body["grants"] != json!([]) || household != json!("edit") {
                bodies.push(body.clone());
            }
            let of_user_groups = user_group_grants(fields);
            if !of_user_groups.is_empty() {
                body["user_group_grants"] = json!(of_user_groups);
                bodies.push(body);
            }
            for body in bodies {
                let _ = routes::collections::replace_collection_sharing(
                    user.clone(),
                    st(),
                    Path(id),
                    HeaderMap::new(),
                    extract::Json(input(body)?),
                )
                .await?;
            }
        }
        Kind::Release => {
            // Its Media and Tracks take their ids too.
            for (medium_id, medium) in parts(fields, "medium") {
                if let Some(position) = medium["position"].as_i64() {
                    restoring.media.insert(position as i32, medium_id);
                }
            }
            for (track_id, track) in parts(fields, "track") {
                if let (Some(medium_id), Some(position)) =
                    (track["medium_id"].as_i64(), track["position"].as_i64())
                {
                    restoring
                        .tracks
                        .insert((medium_id, position as i32), track_id);
                }
            }
            let body = release_body(fields, &Map::new());
            let _ = scope(
                restoring,
                routes::releases::create_release(user.clone(), st(), extract::Json(input(body)?)),
            )
            .await
            .map_err(taken)?;
        }
        Kind::Copy => {
            let mut body = own(fields, &[]);
            body.insert("discs".to_owned(), Value::Array(copy_discs(fields, None)));
            let _ = scope(
                restoring,
                routes::copies::create_copy(
                    user.clone(),
                    st(),
                    extract::Json(input(Value::Object(body))?),
                ),
            )
            .await
            .map_err(taken)?;
        }
    }
    Ok(())
}

/// Delete the object `kind`'s `id`, made by the Change set being undone,
/// through its route.
async fn delete(state: &AppState, user: &User, kind: Kind, id: i64) -> Result<(), ApiError> {
    let st = || State(state.clone());
    match kind {
        Kind::Release => {
            routes::releases::delete_release(user.clone(), st(), Path(id)).await?;
        }
        Kind::Artist => {
            routes::artists::delete_artist(user.clone(), st(), Path(id)).await?;
        }
        Kind::Copy => {
            routes::copies::delete_copy(
                user.clone(),
                st(),
                Path(id),
                Query(routes::copies::DeleteCopyParams {
                    remove_from_discogs: false,
                }),
            )
            .await?;
        }
        Kind::Collection => {
            routes::collections::delete_collection(user.clone(), st(), Path(id)).await?;
        }
        Kind::Location => {
            routes::locations::delete_location(user.clone(), st(), Path(id)).await?;
        }
        Kind::MediaLibrary => {
            if !user.is_admin {
                return Err(ApiError::Forbidden(crate::auth::ADMIN_ONLY.to_owned()));
            }
            routes::media_libraries::delete_media_library(
                Admin(user.clone()),
                st(),
                Path(id),
                Query(routes::media_libraries::DeleteMediaLibraryParams::default()),
            )
            .await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_restore_leaves_out_what_cant_come_back() {
        let state = |value: Value| -> Map<String, Value> { serde_json::from_value(value).unwrap() };
        // A Copy's Photos: their images aren't kept.
        let (fields, left_out) = restored_fields(
            Kind::Copy,
            &state(json!({"notes": "Kept", "photo:4": {"caption": "Front"}, "disc:2": "NM"})),
        );
        assert_eq!(fields.keys().collect::<Vec<_>>(), ["disc:2", "notes"]);
        assert_eq!(left_out.len(), 1);
        assert_eq!(left_out[0].field.as_deref(), Some("photo:4"));
        assert_eq!(left_out[0].reason, LeftOutReason::ImageGone);
        // A Collection's Discogs link and import filter.
        let (fields, left_out) = restored_fields(
            Kind::Collection,
            &state(
                json!({"name": "CDs", "discogs_account": "sam", "import_filter": {"formats": []}}),
            ),
        );
        assert_eq!(fields.keys().collect::<Vec<_>>(), ["name"]);
        assert!(
            left_out
                .iter()
                .all(|left| left.reason == LeftOutReason::NotUndoable)
        );
        assert_eq!(left_out.len(), 2);
        // A Release's MusicBrainz IDs: only a pull sets them.
        let (fields, left_out) = restored_fields(
            Kind::Release,
            &state(json!({
                "musicbrainz_release_group_id": "x",
                "track:7": {"position": 1, "musicbrainz_recording_id": "r", "musicbrainz_track_id": null},
            })),
        );
        assert!(fields["track:7"].get("musicbrainz_recording_id").is_none());
        assert_eq!(left_out.len(), 2);
    }

    #[test]
    fn restores_are_made_parents_first() {
        let fields =
            |value: Value| -> Map<String, Value> { serde_json::from_value(value).unwrap() };
        let ordered = in_order(vec![
            (Kind::Copy, 9, Map::new()),
            (Kind::Location, 3, fields(json!({"parent_id": 2}))),
            (Kind::Location, 2, fields(json!({"parent_id": 1}))),
            (Kind::Location, 1, fields(json!({"parent_id": null}))),
            (Kind::Release, 5, Map::new()),
            (Kind::Collection, 4, Map::new()),
        ]);
        let order: Vec<(Kind, i64)> = ordered.iter().map(|(kind, id, _)| (*kind, *id)).collect();
        assert_eq!(
            order,
            [
                (Kind::Location, 1),
                (Kind::Location, 2),
                (Kind::Location, 3),
                (Kind::Collection, 4),
                (Kind::Release, 5),
                (Kind::Copy, 9),
            ]
        );
    }

    #[test]
    fn a_release_body_nests_its_tracks_and_keeps_the_ids_it_has() {
        let fields: Map<String, Value> = serde_json::from_value(json!({
            "title": {"original": "A", "variants": []},
            "medium:1": {"position": 1, "title": null, "format": "cd", "disc_ids": []},
            "medium:9": {"position": 2, "title": null, "format": "cd", "disc_ids": []},
            "track:5": {"medium_id": 9, "position": 1, "number": "1",
                        "title": {"original": "T", "variants": []}, "artist_credit": null,
                        "length_ms": null},
            "track:2": {"medium_id": 1, "position": 1, "number": "1",
                        "title": {"original": "U", "variants": []}, "artist_credit": null,
                        "length_ms": null},
        }))
        .unwrap();
        // Medium 9 and Track 5 are put back: they aren't there now.
        let current: Map<String, Value> =
            serde_json::from_value(json!({"medium:1": {}, "track:2": {}})).unwrap();
        let body = release_body(&fields, &current);
        assert_eq!(body["media"][0]["id"], 1);
        assert_eq!(body["media"][0]["tracks"][0]["id"], 2);
        assert!(body["media"][1].get("id").is_none());
        assert!(body["media"][1]["tracks"][0].get("id").is_none());
        assert!(body["media"][1]["tracks"][0].get("medium_id").is_none());
        assert_eq!(body["title"]["original"], "A");
    }
}
