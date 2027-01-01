//! The tools for changing the collection (#463). None is listed to a
//! Read-only token. The update tools take only the fields to change and
//! save through [`edit`](crate::mcp::edit::edit): read, change, save on the
//! revision read, retried once after another's save unless `revision`
//! makes the save strict.

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{
    Effect, Tool, schema,
    shape::{artist_summary, compact, copy_summary, listed, location, release_summary},
};
use crate::mcp::{
    Call, ToolError, arguments,
    edit::{Change, apply, edit, given},
};

const UPDATE: Effect = Effect::Changes {
    destructive: false,
    idempotent: true,
};

const ADD: Effect = Effect::Changes {
    destructive: false,
    idempotent: false,
};

const DESTROY: Effect = Effect::Changes {
    destructive: true,
    idempotent: false,
};

/// Grade every Disc of `input` the Copy has as `condition`: a missing one
/// can't be graded.
fn grade(input: &mut Value, condition: &impl serde::Serialize) {
    for disc in input["discs"].as_array_mut().into_iter().flatten() {
        if disc["missing"] != true {
            disc["media_condition"] = json!(condition);
        }
    }
}

/// A Copy as `PUT /api/copies/{id}` takes it, from the Copy as read.
fn copy_input(copy: &Value) -> Value {
    let discs: Vec<Value> = copy["discs"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|disc| {
            json!({
                "medium_id": disc["medium_id"],
                "media_condition": disc["media_condition"],
                "missing": disc["missing"].as_bool().unwrap_or(false),
            })
        })
        .collect();
    json!({
        "collection_id": copy["collection_id"],
        "location_id": copy["location_id"],
        "notes": copy["notes"],
        "sleeve_condition": copy["sleeve_condition"],
        "sleeve_type": copy["sleeve_type"],
        "discogs_folder_id": copy["discogs_folder_id"],
        "discs": discs,
    })
}

/// A Copy as a change tool answers it.
fn saved_copy(call: &Call, copy: &Value) -> Value {
    let mut shaped = copy_summary(call, copy);
    shaped["revision"] = copy["revision"].clone();
    shaped
}

// ---- Copies ---------------------------------------------------------------

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct AddCopyArguments {
    /// physical (the default: a CD, a record, with a Disc of each Medium)
    /// or digital (files: a download, a rip of someone else's CD), which
    /// has no Discs, conditions or sleeve, and never goes to Discogs.
    #[serde(default)]
    kind: Option<String>,
    /// The Collection to add it to (from list_collections).
    collection_id: i64,
    /// A Release already in Discurator, by its id.
    #[serde(default)]
    release_id: Option<i64>,
    /// The CD's barcode: used only when exactly one Release in Discurator
    /// has it; otherwise the answer lists the candidates to pick from by id.
    #[serde(default)]
    barcode: Option<String>,
    /// A MusicBrainz release, by its ID: its Release, or a new one made
    /// from it.
    #[serde(default)]
    musicbrainz_id: Option<String>,
    /// A Discogs release, by its number: its Release, or a new one made
    /// from it.
    #[serde(default)]
    discogs_id: Option<i64>,
    /// The Location it is kept in (from list_locations).
    #[serde(default)]
    location_id: Option<i64>,
    /// Every Disc's condition, a Discogs grade: P, F, G, G+, VG, VG+, NM or
    /// M.
    #[serde(default)]
    media_condition: Option<String>,
    /// The sleeve's condition: a Discogs grade, Generic or No Cover.
    #[serde(default)]
    sleeve_condition: Option<String>,
    /// Which of the parts its Release comes with ("obi", "slipcase") the
    /// Copy hasn't got. Only parts the Release comes with, as get_release
    /// says (for a Release made from a source, as the source says); none
    /// for a Digital Copy.
    #[serde(default)]
    missing_parts: Option<Vec<String>>,
    /// Notes about this Copy.
    #[serde(default)]
    notes: Option<String>,
}

pub const ADD_COPY: Tool = Tool {
    name: "add_copy",
    title: "Add a Copy",
    description: "Add a Copy (a physical CD or record, or a Digital Copy, which is files) to a \
        Collection, of a Release given by its id, its \
        barcode, or a MusicBrainz or Discogs release. A MusicBrainz or Discogs release no Release \
        is linked to yet makes a new Release from it, as Add does. A barcode is used only when \
        exactly one Release in Discurator has it: editions differ, so otherwise the answer lists \
        the candidates (lookup_barcode shows them too) and nothing is added. Optionally into a \
        Location, with conditions, the parts it is missing (an obi or slipcase its Release comes \
        with) and notes.",
    schema: schema::<AddCopyArguments>,
    effect: ADD,
    admin: false,
    raw_api: false,
    routes: &[
        ("post", "/api/copies/add"),
        ("get", "/api/barcodes/{barcode}"),
        ("get", "/api/copies/{id}"),
        ("put", "/api/copies/{id}"),
    ],
    run: |call, arguments| Box::pin(add_copy(call, arguments)),
};

async fn add_copy(call: Call, given: Value) -> Result<Value, ToolError> {
    let arguments: AddCopyArguments = arguments(given)?;
    let chosen = [
        arguments.release_id.is_some(),
        arguments.barcode.is_some(),
        arguments.musicbrainz_id.is_some() || arguments.discogs_id.is_some(),
    ];
    if chosen.iter().filter(|given| **given).count() != 1 {
        return Err(ToolError::bad_request(
            "give one of release_id, barcode, or musicbrainz_id and discogs_id",
        ));
    }
    let mut release_id = arguments.release_id;
    if let Some(barcode) = &arguments.barcode {
        let barcode: String = barcode
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '-')
            .collect();
        let found = call
            .get(
                &format!("/api/barcodes/{barcode}"),
                &json!({"collection_id": arguments.collection_id}),
            )
            .await?;
        let releases = found["releases"].as_array().cloned().unwrap_or_default();
        match releases.as_slice() {
            [one] => release_id = one["release"]["id"].as_i64(),
            _ => {
                let candidates: Vec<Value> = releases
                    .iter()
                    .map(|known| release_summary(&call, &known["release"]))
                    .collect();
                return Err(ToolError {
                    code: "conflict".to_owned(),
                    message: format!(
                        "{} Releases in Discurator have this barcode: pick one by release_id, or \
                         add one from MusicBrainz or Discogs (lookup_barcode lists them)",
                        releases.len()
                    ),
                    status: None,
                    details: Some(json!({"candidates": candidates})),
                });
            }
        }
    }
    let body = compact(json!({
        "kind": arguments.kind,
        "collection_id": arguments.collection_id,
        "release_id": release_id,
        "musicbrainz_id": arguments.musicbrainz_id,
        "discogs_id": arguments.discogs_id,
        "location_id": arguments.location_id,
        "sleeve_condition": arguments.sleeve_condition,
        "missing_parts": arguments.missing_parts,
        "notes": arguments.notes,
    }));
    let added = call.post("/api/copies/add", &body).await?;
    let mut copy = added["copy"].clone();
    if let Some(condition) = &arguments.media_condition {
        let id = copy["id"].clone();
        copy = edit(&call, &format!("/api/copies/{id}"), None, |read| {
            let mut input = copy_input(read);
            grade(&mut input, condition);
            Ok(input)
        })
        .await?;
    }
    let mut answer = saved_copy(&call, &copy);
    answer["release_created"] = added["release_created"].clone();
    answer["linked"] = added["linked"].clone();
    if added["warnings"].as_array().is_some_and(|w| !w.is_empty()) {
        answer["warnings"] = added["warnings"].clone();
    }
    Ok(answer)
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct UpdateCopyArguments {
    /// The Copy's id.
    id: i64,
    /// The revision the change is meant for, from get_copy: if the Copy has
    /// changed since, nothing is saved and the answer is a conflict. Left
    /// out, the change is made on the Copy as it is.
    #[serde(default)]
    revision: Option<i64>,
    /// Another Collection to move it to.
    #[serde(default)]
    collection_id: Option<i64>,
    /// The Location it is kept in; null for none.
    #[serde(default, deserialize_with = "given")]
    location_id: Change<i64>,
    /// Every Disc's condition but the missing ones', a Discogs grade (P,
    /// F, G, G+, VG, VG+, NM, M); null for not graded.
    #[serde(default, deserialize_with = "given")]
    media_condition: Change<String>,
    /// The positions of the Discs the Copy hasn't got (lost, say), from 1;
    /// [] for none. A missing Disc isn't graded, and the Copy's condition
    /// and rip state are its other Discs'. Left out, as they are.
    #[serde(default)]
    missing_discs: Option<Vec<i64>>,
    /// Which of the parts its Release comes with ("obi", "slipcase") the
    /// Copy hasn't got: the whole set, [] for none missing. Left out, as
    /// they are.
    #[serde(default)]
    missing_parts: Option<Vec<String>>,
    /// The sleeve's condition: a Discogs grade, Generic or No Cover; null
    /// for not graded.
    #[serde(default, deserialize_with = "given")]
    sleeve_condition: Change<String>,
    /// The sleeve's type (Jewel case, Digipak, …); null for none.
    #[serde(default, deserialize_with = "given")]
    sleeve_type: Change<String>,
    /// Notes about this Copy; null for none.
    #[serde(default, deserialize_with = "given")]
    notes: Change<String>,
    /// The Discs' Pressing details (#865), each by its position: those
    /// given change, null clears one, the rest stay.
    #[serde(default)]
    pressing_details: Option<Vec<PressingArguments>>,
}

/// One Disc's Pressing details, as printed on it.
#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct PressingArguments {
    /// The Disc's position in the Copy, from 1.
    position: i64,
    /// The matrix/runout, one line each; null for none.
    #[serde(default, deserialize_with = "given")]
    matrix: Change<String>,
    /// The mastering SID code; null for none.
    #[serde(default, deserialize_with = "given")]
    mastering_sid: Change<String>,
    /// The mould SID code; null for none.
    #[serde(default, deserialize_with = "given")]
    mould_sid: Change<String>,
}

pub const UPDATE_COPY: Tool = Tool {
    name: "update_copy",
    title: "Update a Copy",
    description: "Change a Copy: give only the fields to change (null clears one); the others \
        stay as they are. Its Collection, Location, conditions, sleeve type, notes, the Discs \
        and parts it hasn't got, and its Discs' Pressing details. Pass \
        `revision` from get_copy to save only if nobody has changed it since.",
    schema: schema::<UpdateCopyArguments>,
    effect: UPDATE,
    admin: false,
    raw_api: false,
    routes: &[("get", "/api/copies/{id}"), ("put", "/api/copies/{id}")],
    run: |call, arguments| Box::pin(update_copy(call, arguments)),
};

async fn update_copy(call: Call, given: Value) -> Result<Value, ToolError> {
    let changes: UpdateCopyArguments = arguments(given)?;
    let path = format!("/api/copies/{}", changes.id);
    let saved = edit(&call, &path, changes.revision, |read| {
        let mut input = copy_input(read);
        if let Some(collection) = changes.collection_id {
            input["collection_id"] = json!(collection);
        }
        apply(&mut input, "location_id", &changes.location_id);
        apply(&mut input, "sleeve_condition", &changes.sleeve_condition);
        apply(&mut input, "sleeve_type", &changes.sleeve_type);
        apply(&mut input, "notes", &changes.notes);
        if let Some(parts) = &changes.missing_parts {
            input["missing_parts"] = json!(parts);
        }
        if let Some(missing) = &changes.missing_discs {
            let positions: Vec<(Value, Value)> = read["discs"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|disc| (disc["medium_id"].clone(), disc["position"].clone()))
                .collect();
            for disc in input["discs"].as_array_mut().into_iter().flatten() {
                let position = positions
                    .iter()
                    .find(|(medium, _)| *medium == disc["medium_id"])
                    .and_then(|(_, position)| position.as_i64());
                let is_missing = position.is_some_and(|position| missing.contains(&position));
                disc["missing"] = json!(is_missing);
                if is_missing {
                    disc["media_condition"] = Value::Null;
                }
            }
        }
        if let Some(condition) = &changes.media_condition {
            grade(&mut input, condition);
        }
        for pressing in changes.pressing_details.iter().flatten() {
            let medium = read["discs"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|disc| disc["position"].as_i64() == Some(pressing.position))
                .map(|disc| disc["medium_id"].clone())
                .ok_or_else(|| {
                    ToolError::bad_request(format!(
                        "the Copy has no Disc at position {}",
                        pressing.position
                    ))
                })?;
            for disc in input["discs"].as_array_mut().into_iter().flatten() {
                if disc["medium_id"] == medium {
                    apply(disc, "matrix", &pressing.matrix);
                    apply(disc, "mastering_sid", &pressing.mastering_sid);
                    apply(disc, "mould_sid", &pressing.mould_sid);
                }
            }
        }
        Ok(input)
    })
    .await?;
    Ok(saved_copy(&call, &saved))
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct MoveCopiesArguments {
    /// The Copies to move, by id.
    copy_ids: Vec<i64>,
    /// The Location to move them to (from list_locations); null for none.
    location_id: Option<i64>,
}

/// The most Copies one `move_copies` moves.
const MOVE_MAX: usize = 200;

pub const MOVE_COPIES: Tool = Tool {
    name: "move_copies",
    title: "Move Copies",
    description: "Move several Copies to one Location (or to none, with null), each changed on \
        its own as update_copy would, at most 200 at a time. Answers the Copies moved and, for \
        any that couldn't be, why.",
    schema: schema::<MoveCopiesArguments>,
    effect: UPDATE,
    admin: false,
    raw_api: false,
    routes: &[("get", "/api/copies/{id}"), ("put", "/api/copies/{id}")],
    run: |call, arguments| Box::pin(move_copies(call, arguments)),
};

async fn move_copies(call: Call, given: Value) -> Result<Value, ToolError> {
    let MoveCopiesArguments {
        copy_ids,
        location_id,
    } = arguments(given)?;
    if copy_ids.is_empty() || copy_ids.len() > MOVE_MAX {
        return Err(ToolError::bad_request(format!(
            "give 1 to {MOVE_MAX} Copies"
        )));
    }
    let mut moved = Vec::new();
    let mut failed = Vec::new();
    for id in copy_ids {
        let saved = edit(&call, &format!("/api/copies/{id}"), None, |read| {
            let mut input = copy_input(read);
            input["location_id"] = json!(location_id);
            Ok(input)
        })
        .await;
        match saved {
            Ok(copy) => moved.push(saved_copy(&call, &copy)),
            Err(error) => failed.push(json!({"id": id, "error": error.into_value()})),
        }
    }
    Ok(json!({"moved": moved, "failed": failed}))
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct DeleteCopyArguments {
    /// The Copy's id.
    id: i64,
    /// Also remove it from its Collection's Discogs account. Left out, its
    /// Discogs item stays.
    #[serde(default)]
    remove_from_discogs: Option<bool>,
}

pub const DELETE_COPY: Tool = Tool {
    name: "delete_copy",
    title: "Delete a Copy",
    description: "Delete a Copy and its Discs, for good. A Copy whose Discs have Rips can't be \
        deleted. Its item on Discogs stays unless remove_from_discogs is true. Its Release stays.",
    schema: schema::<DeleteCopyArguments>,
    effect: DESTROY,
    admin: false,
    raw_api: false,
    routes: &[("delete", "/api/copies/{id}")],
    run: |call, arguments| Box::pin(delete_copy(call, arguments)),
};

async fn delete_copy(call: Call, given: Value) -> Result<Value, ToolError> {
    let DeleteCopyArguments {
        id,
        remove_from_discogs,
    } = arguments(given)?;
    let path = match remove_from_discogs {
        Some(true) => format!("/api/copies/{id}?remove_from_discogs=true"),
        _ => format!("/api/copies/{id}"),
    };
    call.delete(&path).await?;
    Ok(json!({"deleted": id}))
}

// ---- Releases -------------------------------------------------------------

/// A Release as `PUT /api/releases/{id}` takes it, from the Release as
/// read: every Medium and Track kept by its id.
fn release_input(release: &Value) -> Value {
    fn credit(credit: &Value) -> Value {
        if credit.is_null() {
            return Value::Null;
        }
        let entries: Vec<Value> = credit["entries"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|entry| {
                json!({
                    "artist_id": entry["artist"]["id"],
                    "credited_name": entry["credited_name"],
                    "join_phrase": entry["join_phrase"],
                })
            })
            .collect();
        json!({"entries": entries})
    }
    let media: Vec<Value> = release["media"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|medium| {
            let tracks: Vec<Value> = medium["tracks"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|track| {
                    json!({
                        "id": track["id"],
                        "position": track["position"],
                        "number": track["number"],
                        "title": track["title"],
                        "length_ms": track["length_ms"],
                        "artist_credit": credit(&track["artist_credit"]),
                    })
                })
                .collect();
            json!({
                "id": medium["id"],
                "position": medium["position"],
                "title": medium["title"],
                "disc_ids": medium["disc_ids"],
                "tracks": tracks,
            })
        })
        .collect();
    json!({
        "title": release["title"],
        "artist_credit": credit(&release["artist_credit"]),
        "date": release["date"],
        "country": release["country"],
        "label": release["label"],
        "catalogue_number": release["catalogue_number"],
        "barcode": release["barcode"],
        "genre": release["genre"],
        "release_type": release["release_type"],
        "notes": release["notes"],
        "musicbrainz_id": release["musicbrainz_id"],
        "discogs_id": release["discogs_id"],
        "media": media,
    })
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct UpdateReleaseArguments {
    /// The Release's id.
    id: i64,
    /// The revision the change is meant for, from get_release: if the
    /// Release has changed since, nothing is saved and the answer is a
    /// conflict. Left out, the change is made on the Release as it is.
    #[serde(default)]
    revision: Option<i64>,
    /// The title's Original, as printed, in its own script. Its Variants
    /// stay.
    #[serde(default)]
    title: Option<String>,
    /// The release date at the precision known: 1999, 1999-03 or
    /// 1999-03-10; null for unknown.
    #[serde(default, deserialize_with = "given")]
    date: Change<String>,
    /// The country of release, an ISO 3166-1 alpha-2 code; null for none.
    #[serde(default, deserialize_with = "given")]
    country: Change<String>,
    /// The label; null for none.
    #[serde(default, deserialize_with = "given")]
    label: Change<String>,
    /// The catalogue number; null for none.
    #[serde(default, deserialize_with = "given")]
    catalogue_number: Change<String>,
    /// The barcode; null for none.
    #[serde(default, deserialize_with = "given")]
    barcode: Change<String>,
    /// The genre; null for none.
    #[serde(default, deserialize_with = "given")]
    genre: Change<String>,
    /// Every label and catalogue number, the main one first: the whole
    /// list, [] for none. Given, `label` and `catalogue_number` are left
    /// out: they are its first entry's.
    #[serde(default)]
    labels: Option<Vec<LabelArguments>>,
    /// Every genre, the main one first: the whole list, [] for none.
    /// Given, `genre` is left out: it is the first.
    #[serde(default)]
    genres: Option<Vec<String>>,
    /// What it was published in, in MusicBrainz's terms: jewel_case,
    /// slim_jewel_case, super_jewel_box, digipak, digifile, digibook, book,
    /// box, cardboard_sleeve, gatefold_cover, plastic_sleeve, other, or
    /// none (published without); null for not known.
    #[serde(default, deserialize_with = "given")]
    packaging: Change<String>,
    /// What it comes with: obi, slipcase; [] for nothing.
    #[serde(default)]
    comes_with: Option<Vec<String>>,
    /// Its release status: official, promotion, bootleg, pseudo_release,
    /// withdrawn or cancelled; null for not known.
    #[serde(default, deserialize_with = "given")]
    status: Change<String>,
    /// When its music first came out, at the precision known (1999,
    /// 1999-03, 1999-03-10); null for not known.
    #[serde(default, deserialize_with = "given")]
    original_date: Change<String>,
    /// What kind of Release it is: album, single, ep, compilation, live,
    /// soundtrack or other; null for unknown.
    #[serde(default, deserialize_with = "given")]
    release_type: Change<String>,
    /// Notes about the Release; null for none.
    #[serde(default, deserialize_with = "given")]
    notes: Change<String>,
    /// The MusicBrainz release it is, by ID; null to unlink it.
    #[serde(default, deserialize_with = "given")]
    musicbrainz_id: Change<String>,
    /// The Discogs release it is, by number; null to unlink it.
    #[serde(default, deserialize_with = "given")]
    discogs_id: Change<i64>,
}

/// One Labels entry: a label, a catalogue number, or both.
#[derive(Deserialize, serde::Serialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct LabelArguments {
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    catalogue_number: Option<String>,
}

pub const UPDATE_RELEASE: Tool = Tool {
    name: "update_release",
    title: "Update a Release",
    description: "Change a Release's own fields: give only the ones to change (null clears one); \
        the rest, its Media, Tracks and Artist credit included, stay as they are. A Release is \
        shared by everyone's Copies of it. To copy fields from MusicBrainz or Discogs instead, \
        use pull_release. Pass `revision` from get_release to save only if nobody has changed it \
        since.",
    schema: schema::<UpdateReleaseArguments>,
    effect: UPDATE,
    admin: false,
    raw_api: false,
    routes: &[("get", "/api/releases/{id}"), ("put", "/api/releases/{id}")],
    run: |call, arguments| Box::pin(update_release(call, arguments)),
};

async fn update_release(call: Call, given: Value) -> Result<Value, ToolError> {
    let changes: UpdateReleaseArguments = arguments(given)?;
    let path = format!("/api/releases/{}", changes.id);
    let saved = edit(&call, &path, changes.revision, |read| {
        let mut input = release_input(read);
        if let Some(title) = &changes.title {
            input["title"]["original"] = json!(title);
        }
        apply(&mut input, "date", &changes.date);
        apply(&mut input, "country", &changes.country);
        apply(&mut input, "label", &changes.label);
        apply(&mut input, "catalogue_number", &changes.catalogue_number);
        apply(&mut input, "barcode", &changes.barcode);
        apply(&mut input, "genre", &changes.genre);
        apply(&mut input, "release_type", &changes.release_type);
        apply(&mut input, "packaging", &changes.packaging);
        apply(&mut input, "status", &changes.status);
        apply(&mut input, "original_date", &changes.original_date);
        if let Some(parts) = &changes.comes_with {
            input["comes_with"] = json!(parts);
        }
        // A list replaces its single field, as the API takes them.
        if let Some(labels) = &changes.labels {
            let object = input.as_object_mut().expect("an object");
            object.remove("label");
            object.remove("catalogue_number");
            object.insert("labels".to_owned(), json!(labels));
        }
        if let Some(genres) = &changes.genres {
            let object = input.as_object_mut().expect("an object");
            object.remove("genre");
            object.insert("genres".to_owned(), json!(genres));
        }
        apply(&mut input, "notes", &changes.notes);
        apply(&mut input, "musicbrainz_id", &changes.musicbrainz_id);
        apply(&mut input, "discogs_id", &changes.discogs_id);
        Ok(input)
    })
    .await?;
    let mut answer = release_summary(&call, &saved);
    answer["revision"] = saved["revision"].clone();
    Ok(answer)
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct PullArguments {
    /// The Release's id.
    id: i64,
    /// Where from: musicbrainz or discogs. The Release must be linked to a
    /// release there. Left out with `picks`, each field's own.
    #[serde(default)]
    source: Option<String>,
    /// The fields to pull from `source`: title, title_variants,
    /// artist_credit, date, labels, barcode, country, genres, release_type,
    /// packaging, comes_with, status, original_date, tracklist,
    /// tracklist_variants, isrcs. Left out, all of them.
    #[serde(default)]
    fields: Option<Vec<String>>,
    /// Instead of `source` and `fields`: for each field, where from,
    /// musicbrainz, discogs, or for labels, genres and isrcs combine (the
    /// Release's entries, then each source's, without duplicates), from
    /// both at once (#862). The fields left out keep the Release's.
    #[serde(default)]
    picks: Option<Map<String, Value>>,
}

pub const PULL_RELEASE: Tool = Tool {
    name: "pull_release",
    title: "Pull a Release's fields",
    description: "Copy fields into a Release from what MusicBrainz or Discogs said about the \
        release it is linked to (the newest Snapshot Discurator keeps), replacing the Release's \
        own: some fields, or all, from one `source`; or with `picks`, each field from either \
        source, and labels, genres and ISRCs combined from both (a source that doesn't answer \
        fails only the picks from it). Answers which fields still differ afterwards, the \
        sources that didn't answer, and the Release's page.",
    schema: schema::<PullArguments>,
    effect: Effect::Changes {
        destructive: false,
        idempotent: true,
    },
    admin: false,
    raw_api: false,
    routes: &[
        ("post", "/api/releases/{id}/pull/{source}"),
        ("post", "/api/releases/{id}/pull"),
    ],
    run: |call, arguments| Box::pin(pull_release(call, arguments)),
};

async fn pull_release(call: Call, given: Value) -> Result<Value, ToolError> {
    let PullArguments {
        id,
        source,
        fields,
        picks,
    } = arguments(given)?;
    if let Some(picks) = picks {
        if source.is_some() || fields.is_some() {
            return Err(ToolError::bad_request(
                "give either picks, or a source and its fields",
            ));
        }
        let diff = call
            .post(
                &format!("/api/releases/{id}/pull"),
                &json!({"picks": picks}),
            )
            .await?;
        // Per field, the sources whose value still differs.
        let differ: Map<String, Value> = diff["fields"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|field| {
                let sources: Vec<&str> = ["musicbrainz", "discogs"]
                    .into_iter()
                    .filter(|source| field[*source]["comparison"] == "differs")
                    .collect();
                (!sources.is_empty()).then(|| {
                    (
                        field["field"].as_str().unwrap_or_default().to_owned(),
                        json!(sources),
                    )
                })
            })
            .collect();
        return Ok(compact(json!({
            "id": id,
            "still_different": differ,
            // The sources that didn't answer (#943), with why.
            "not_answering": listed(&diff["failed"]),
            "url": call.url(&format!("/releases/{id}")),
        })));
    }
    let Some(source) = source else {
        return Err(ToolError::bad_request(
            "give a source (musicbrainz or discogs), or picks",
        ));
    };
    if source != "musicbrainz" && source != "discogs" {
        return Err(ToolError::bad_request("source is musicbrainz or discogs"));
    }
    let fields = match fields {
        Some(fields) => json!(fields),
        None => json!("all"),
    };
    let diff = call
        .post(
            &format!("/api/releases/{id}/pull/{source}"),
            &json!({"fields": fields}),
        )
        .await?;
    let differ: Vec<Value> = diff["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|field| field["differs"] == true)
        .map(|field| field["field"].clone())
        .collect();
    Ok(compact(json!({
        "id": id,
        "source": source,
        "snapshot": diff["snapshot"],
        "still_different": differ,
        "warnings": diff["warnings"],
        "url": call.url(&format!("/releases/{id}")),
    })))
}

// ---- Artists --------------------------------------------------------------

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct UpdateArtistArguments {
    /// The Artist's id.
    id: i64,
    /// The revision the change is meant for, from get_artist: if the Artist
    /// has changed since, nothing is saved and the answer is a conflict.
    #[serde(default)]
    revision: Option<i64>,
    /// The name's Original, in its own script. Its Variants stay.
    #[serde(default)]
    name: Option<String>,
    /// What lists order it by (`Beatles, The`); null for the name's
    /// Original.
    #[serde(default, deserialize_with = "given")]
    sort_name: Change<String>,
    /// The MusicBrainz artist it is, by ID; null to unlink it.
    #[serde(default, deserialize_with = "given")]
    musicbrainz_id: Change<String>,
    /// The Discogs artist it is, by number; null to unlink it.
    #[serde(default, deserialize_with = "given")]
    discogs_id: Change<i64>,
    /// What it is: person, group, orchestra, choir, character or other;
    /// null for not known.
    #[serde(default, deserialize_with = "given")]
    artist_type: Change<String>,
    /// Where it is from, as MusicBrainz names it (a city or a country);
    /// null for not known.
    #[serde(default, deserialize_with = "given")]
    area: Change<String>,
    /// Its country, an ISO 3166-1 alpha-2 code; null for not known.
    #[serde(default, deserialize_with = "given")]
    country: Change<String>,
    /// When it began (born, formed), at the precision known; null for not
    /// known.
    #[serde(default, deserialize_with = "given")]
    begin_date: Change<String>,
    /// When it ended (died, broke up); null for not known.
    #[serde(default, deserialize_with = "given")]
    end_date: Change<String>,
    /// What tells it from others of its name; null for none.
    #[serde(default, deserialize_with = "given")]
    disambiguation: Change<String>,
}

pub const UPDATE_ARTIST: Tool = Tool {
    name: "update_artist",
    title: "Update an Artist",
    description: "Change an Artist: give only the fields to change (null clears one), its \
        names, links and details (type, area, country, dates, disambiguation). Every Artist \
        credit naming it shows the change. Pass `revision` from get_artist to save only \
        if nobody has changed it since.",
    schema: schema::<UpdateArtistArguments>,
    effect: UPDATE,
    admin: false,
    raw_api: false,
    routes: &[("get", "/api/artists/{id}"), ("put", "/api/artists/{id}")],
    run: |call, arguments| Box::pin(update_artist(call, arguments)),
};

async fn update_artist(call: Call, given: Value) -> Result<Value, ToolError> {
    let changes: UpdateArtistArguments = arguments(given)?;
    let path = format!("/api/artists/{}", changes.id);
    let saved = edit(&call, &path, changes.revision, |read| {
        let mut input = json!({
            "name": read["name"],
            "sort_name": read["sort_name"],
            "musicbrainz_id": read["musicbrainz_id"],
            "discogs_id": read["discogs_id"],
        });
        if let Some(name) = &changes.name {
            input["name"]["original"] = json!(name);
        }
        apply(&mut input, "sort_name", &changes.sort_name);
        apply(&mut input, "musicbrainz_id", &changes.musicbrainz_id);
        apply(&mut input, "discogs_id", &changes.discogs_id);
        // Left out, the Artist keeps its own (#867).
        apply(&mut input, "artist_type", &changes.artist_type);
        apply(&mut input, "area", &changes.area);
        apply(&mut input, "country", &changes.country);
        apply(&mut input, "begin_date", &changes.begin_date);
        apply(&mut input, "end_date", &changes.end_date);
        apply(&mut input, "disambiguation", &changes.disambiguation);
        Ok(input)
    })
    .await?;
    let mut answer = artist_summary(&call, &saved);
    answer["revision"] = saved["revision"].clone();
    Ok(answer)
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct MergeArtistsArguments {
    /// The Artist to merge away, which is deleted.
    id: i64,
    /// The Artist to keep, which the other merges into.
    into: i64,
    /// Where both have a MusicBrainz ID and they differ: kept or merged,
    /// whose to keep.
    #[serde(default)]
    musicbrainz_id: Option<String>,
    /// Where both have a Discogs ID and they differ: kept or merged.
    #[serde(default)]
    discogs_id: Option<String>,
    /// The merged Artist's revision as last read; the merge is refused if
    /// it has changed since.
    #[serde(default)]
    revision: Option<i64>,
    /// The kept Artist's revision as last read; likewise.
    #[serde(default)]
    into_revision: Option<i64>,
    /// true to change nothing and answer what the merge would do.
    #[serde(default)]
    dry_run: Option<bool>,
}

pub const MERGE_ARTISTS: Tool = Tool {
    name: "merge_artists",
    title: "Merge two Artists",
    description: "Merge an Artist into another that is the same performer or group: every Artist \
        credit naming it names the other instead (reading as before), the kept one gains the \
        IDs and name Variants it lacks, and the merged one is deleted. \
        dry_run answers what it would do.",
    schema: schema::<MergeArtistsArguments>,
    effect: DESTROY,
    admin: false,
    raw_api: false,
    routes: &[("post", "/api/artists/{id}/merge")],
    run: |call, arguments| Box::pin(merge_artists(call, arguments)),
};

async fn merge_artists(call: Call, given: Value) -> Result<Value, ToolError> {
    let merge: MergeArtistsArguments = arguments(given)?;
    let body = compact(json!({
        "into": merge.into,
        "musicbrainz_id": merge.musicbrainz_id,
        "discogs_id": merge.discogs_id,
        "revision": merge.revision,
        "into_revision": merge.into_revision,
        "dry_run": merge.dry_run.unwrap_or(false),
    }));
    let merged = call
        .post(&format!("/api/artists/{}/merge", merge.id), &body)
        .await?;
    let mut kept = artist_summary(&call, &merged["artist"]);
    kept["revision"] = merged["artist"]["revision"].clone();
    Ok(json!({
        "dry_run": merge.dry_run.unwrap_or(false),
        "kept": kept,
        "merged": {"id": merged["merged"]["id"], "name": super::shape::text(&merged["merged"]["name"])},
        "releases": merged["releases"],
        "tracks": merged["tracks"],
        "credited_names": merged["credited_names"],
        "musicbrainz_id": merged["musicbrainz_id"],
        "discogs_id": merged["discogs_id"],
        "variants_added": merged["variants_added"],
    }))
}

// ---- Locations ------------------------------------------------------------

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct CreateLocationArguments {
    /// Its name, unique among its siblings.
    name: String,
    /// The Location it is inside (from list_locations). Left out, at the
    /// top.
    #[serde(default)]
    parent_id: Option<i64>,
    /// Notes about it.
    #[serde(default)]
    notes: Option<String>,
}

pub const CREATE_LOCATION: Tool = Tool {
    name: "create_location",
    title: "Create a Location",
    description: "Create a Location, a physical place Copies are kept in (a room, a shelf, a \
        box), at the top or inside another. Locations are shared by every Collection.",
    schema: schema::<CreateLocationArguments>,
    effect: ADD,
    admin: false,
    raw_api: false,
    routes: &[("post", "/api/locations")],
    run: |call, arguments| Box::pin(create_location(call, arguments)),
};

async fn create_location(call: Call, given: Value) -> Result<Value, ToolError> {
    let CreateLocationArguments {
        name,
        parent_id,
        notes,
    } = arguments(given)?;
    let made = call
        .post(
            "/api/locations",
            &compact(json!({"name": name, "parent_id": parent_id, "notes": notes})),
        )
        .await?;
    let mut answer = location(&call, &made);
    answer["revision"] = made["revision"].clone();
    Ok(answer)
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct UpdateLocationArguments {
    /// The Location's id.
    id: i64,
    /// The revision the change is meant for, from list_locations: if it has
    /// changed since, nothing is saved and the answer is a conflict.
    #[serde(default)]
    revision: Option<i64>,
    /// Its new name.
    #[serde(default)]
    name: Option<String>,
    /// The Location to move it inside, with everything in it; null for the
    /// top.
    #[serde(default, deserialize_with = "given")]
    parent_id: Change<i64>,
    /// Notes about it; null for none.
    #[serde(default, deserialize_with = "given")]
    notes: Change<String>,
}

pub const UPDATE_LOCATION: Tool = Tool {
    name: "update_location",
    title: "Update a Location",
    description: "Rename a Location, move it (with everything inside it) into another or to the \
        top, or change its notes: give only the fields to change (null clears one).",
    schema: schema::<UpdateLocationArguments>,
    effect: UPDATE,
    admin: false,
    raw_api: false,
    routes: &[
        ("get", "/api/locations/{id}"),
        ("put", "/api/locations/{id}"),
    ],
    run: |call, arguments| Box::pin(update_location(call, arguments)),
};

async fn update_location(call: Call, given: Value) -> Result<Value, ToolError> {
    let changes: UpdateLocationArguments = arguments(given)?;
    let path = format!("/api/locations/{}", changes.id);
    let saved = edit(&call, &path, changes.revision, |read| {
        let mut input = Map::new();
        input.insert("name".to_owned(), read["name"].clone());
        input.insert("parent_id".to_owned(), read["parent_id"].clone());
        input.insert("notes".to_owned(), read["notes"].clone());
        let mut input = Value::Object(input);
        if let Some(name) = &changes.name {
            input["name"] = json!(name);
        }
        apply(&mut input, "parent_id", &changes.parent_id);
        apply(&mut input, "notes", &changes.notes);
        Ok(input)
    })
    .await?;
    let mut answer = location(&call, &saved);
    answer["revision"] = saved["revision"].clone();
    Ok(answer)
}
