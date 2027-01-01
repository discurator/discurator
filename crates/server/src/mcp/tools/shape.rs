//! Turning the REST API's answers into what a tool gives an agent: the
//! fields that matter, names as the User reads them, and every object's
//! `url` in the web app.

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::PAGE;
use crate::mcp::Call;

/// A Text (`{original, variants, display}`) as the User reads it.
pub fn text(value: &Value) -> Value {
    match &value["display"]["value"] {
        Value::Null => value["original"].clone(),
        shown => shown.clone(),
    }
}

/// The year of a date (`1999-03-10` → `1999`), if it has one.
fn year(date: &Value) -> Value {
    date.as_str()
        .and_then(|date| date.get(..4))
        .map_or(Value::Null, |year| json!(year))
}

/// `object` without its `null`s, so an answer carries only what is known.
pub fn compact(mut object: Value) -> Value {
    if let Value::Object(map) = &mut object {
        map.retain(|_, value| !value.is_null());
    }
    object
}

/// `list`, or null when it is empty, for [`compact`] to leave out.
pub fn listed(list: &Value) -> Value {
    match list {
        Value::Array(items) if !items.is_empty() => list.clone(),
        _ => Value::Null,
    }
}

/// A Release in a list: enough to tell editions apart.
pub fn release_summary(call: &Call, release: &Value) -> Value {
    let id = &release["id"];
    compact(json!({
        "id": id,
        "title": text(&release["title"]),
        "artist": release["artist_credit"]["display"],
        "year": year(&release["date"]),
        "date": release["date"],
        "country": release["country"],
        "label": release["label"],
        "catalogue_number": release["catalogue_number"],
        // Every one, the main first (#871); `label`, `catalogue_number` and
        // `genre` are the first's.
        "labels": listed(&release["labels"]),
        "barcode": release["barcode"],
        "genre": release["genre"],
        "genres": listed(&release["genres"]),
        "release_type": release["release_type"],
        "packaging": release["packaging"],
        "comes_with": listed(&release["comes_with"]),
        "status": release["status"],
        "original_date": release["original_date"],
        "media": release["medium_count"],
        "tracks": release["track_count"],
        "musicbrainz_id": release["musicbrainz_id"],
        "discogs_id": release["discogs_id"],
        "url": call.url(&format!("/releases/{id}")),
    }))
}

/// A Copy in a list: its Release in short, where it is and how it is.
pub fn copy_summary(call: &Call, copy: &Value) -> Value {
    let id = &copy["id"];
    let release = &copy["release"];
    compact(json!({
        "id": id,
        "kind": copy["kind"],
        "release": compact(json!({
            "id": release["id"],
            "title": text(&release["title"]),
            "artist": release["artist_credit"]["display"],
            "year": year(&release["date"]),
            "catalogue_number": release["catalogue_number"],
            "url": call.url(&format!("/releases/{}", release["id"])),
        })),
        "collection_id": copy["collection_id"],
        "location_id": copy["location_id"],
        "media_condition": copy["media_condition"],
        "missing_discs": missing_discs(copy),
        "sleeve_condition": copy["sleeve_condition"],
        "rip_state": copy["rip_state"],
        "notes": copy["notes"],
        "url": call.url(&format!("/copies/{id}")),
    }))
}

/// The positions of the Discs a Copy hasn't got, or `null` for none.
fn missing_discs(copy: &Value) -> Value {
    let positions: Vec<Value> = copy["discs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|disc| disc["missing"] == true)
        .map(|disc| disc["position"].clone())
        .collect();
    if positions.is_empty() {
        Value::Null
    } else {
        Value::Array(positions)
    }
}

/// An Artist in a list.
pub fn artist_summary(call: &Call, artist: &Value) -> Value {
    let id = &artist["id"];
    compact(json!({
        "id": id,
        "name": text(&artist["name"]),
        "sort_name": artist["sort_name"],
        "artist_type": artist["artist_type"],
        "area": artist["area"],
        "country": artist["country"],
        "begin_date": artist["begin_date"],
        "end_date": artist["end_date"],
        "disambiguation": artist["disambiguation"],
        "musicbrainz_id": artist["musicbrainz_id"],
        "discogs_id": artist["discogs_id"],
        "url": call.url(&format!("/artists/{id}")),
    }))
}

/// A Collection.
pub fn collection(call: &Call, collection: &Value) -> Value {
    let id = &collection["id"];
    compact(json!({
        "id": id,
        "name": collection["name"],
        "owner": collection["owner"]["name"],
        "copies": collection["copy_count"],
        "access": collection["access"],
        "discogs_username": collection["discogs_username"],
        "url": call.url(&format!("/collections/{id}")),
    }))
}

/// A Location, without its children.
pub fn location(call: &Call, location: &Value) -> Value {
    let id = &location["id"];
    compact(json!({
        "id": id,
        "name": location["name"],
        "path": location["path"].as_array().map(|path| {
            path.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" › ")
        }),
        "parent_id": location["parent_id"],
        "copies": location["copy_count"],
        "copies_inside": location["total_copy_count"],
        "notes": location["notes"],
        "url": call.url(&format!("/locations?location={id}")),
    }))
}

/// An Artist credit: each Artist with its id and the name it is credited
/// under, and how it reads.
pub fn credit(call: &Call, credit: &Value) -> Value {
    let artists: Vec<Value> = credit["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|entry| {
            let id = &entry["artist"]["id"];
            compact(json!({
                "id": id,
                "name": text(&entry["artist"]["name"]),
                "credited_as": match &entry["credited_name"] {
                    Value::Null => Value::Null,
                    name => text(name),
                },
                "join_phrase": entry["join_phrase"],
                "url": call.url(&format!("/artists/{id}")),
            }))
        })
        .collect();
    json!({"reads": credit["display"], "artists": artists})
}

/// A page of a list, at `offset`: what to ask the REST API for.
#[derive(Debug, Clone, Copy, Default, Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
pub struct Paging {
    /// Where to start, from a previous answer's `next`. Leave it out for
    /// the first page.
    #[serde(default)]
    pub offset: Option<u32>,
}

impl Paging {
    /// `query`, an object, with the page's `limit` and `offset` added.
    pub fn add_to(self, mut query: Value) -> Value {
        if let Value::Object(map) = &mut query {
            map.insert("limit".to_owned(), json!(PAGE));
            map.insert("offset".to_owned(), json!(self.offset.unwrap_or(0)));
        }
        query
    }

    /// The answer for a page: `items` under `name`, the `total`, and
    /// `next`, the offset of the following page while there is one.
    pub fn answer(self, name: &str, items: Vec<Value>, total: &Value) -> Value {
        let offset = u64::from(self.offset.unwrap_or(0));
        let end = offset + items.len() as u64;
        let total = total.as_u64().unwrap_or(end);
        let mut answer = Map::new();
        answer.insert(name.to_owned(), Value::Array(items));
        answer.insert("total".to_owned(), json!(total));
        answer.insert(
            "next".to_owned(),
            if end < total { json!(end) } else { Value::Null },
        );
        Value::Object(answer)
    }
}
