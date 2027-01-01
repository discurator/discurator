//! The tools for searching and reading the collection (#462): Releases,
//! Copies, Artists, Collections and Locations, as the web app's lists and
//! pages show them.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    Effect, Tool, schema,
    shape::{
        Paging, artist_summary, collection, compact, copy_summary, credit, location,
        release_summary, text,
    },
};
use crate::mcp::{Call, ToolError, arguments};

/// How many of each kind `search` gives.
const SEARCH_EACH: u32 = 5;

/// An id, for the `get_…` tools.
#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct ById {
    /// Its id, from a search or a list.
    id: i64,
}

/// No arguments.
#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct Nothing {}

// ---- search ---------------------------------------------------------------

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct SearchArguments {
    /// What to look for: words from a title, an Artist's name, a label, a
    /// genre, a catalogue number or a barcode.
    q: String,
}

pub const SEARCH: Tool = Tool {
    name: "search",
    title: "Search the collection",
    description: "Search Discurator for Releases, Copies and Artists at once, a few of each, by \
        title, Artist, label, genre, catalogue number or barcode. Use it to find ids; then get_release, \
        get_copy or get_artist for the whole of one, or list_releases, list_copies or \
        list_artists for more, filtered. A Release is a published edition, a Copy is one CD \
        somebody owns, an Artist is a performer or group.",
    schema: schema::<SearchArguments>,
    effect: Effect::Reads,
    admin: false,
    raw_api: false,
    routes: &[
        ("get", "/api/releases"),
        ("get", "/api/copies"),
        ("get", "/api/artists"),
    ],
    run: |call, arguments| Box::pin(search(call, arguments)),
};

async fn search(call: Call, given: Value) -> Result<Value, ToolError> {
    let SearchArguments { q } = arguments(given)?;
    let q = q.trim();
    if q.is_empty() {
        return Err(ToolError::bad_request("give something to search for"));
    }
    let query = json!({"q": q, "limit": SEARCH_EACH, "sort": "relevance"});
    let (releases, copies, artists) = tokio::try_join!(
        call.get("/api/releases", &query),
        call.get("/api/copies", &query),
        call.get("/api/artists", &query),
    )?;
    let each = |page: &Value, name: &str, shape: &dyn Fn(&Value) -> Value| {
        json!({
            "found": page["total"],
            "first": page[name].as_array().into_iter().flatten().map(shape).collect::<Vec<_>>(),
        })
    };
    Ok(json!({
        "releases": each(&releases, "releases", &|r| release_summary(&call, r)),
        "copies": each(&copies, "copies", &|c| copy_summary(&call, c)),
        "artists": each(&artists, "artists", &|a| artist_summary(&call, a)),
    }))
}

// ---- lists ----------------------------------------------------------------

/// The filters Copies and Releases share.
#[derive(Deserialize, Serialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct CopyFilters {
    /// Words from a title, an Artist's name, a label, a genre, a catalogue
    /// number or a barcode; also from the Copy's Collection, Location or
    /// notes.
    #[serde(default)]
    q: Option<String>,
    /// Only Copies in these Collections (ids from list_collections). Left
    /// out, every Collection the User may see.
    #[serde(default)]
    collection_id: Vec<i64>,
    /// Only Copies in these Locations (ids from list_locations).
    #[serde(default)]
    location_id: Vec<i64>,
    /// With location_id: Copies in Locations inside them too.
    #[serde(default)]
    sub_locations: Option<bool>,
    /// Only Copies with a Location (true) or without one (false).
    #[serde(default)]
    has_location: Option<bool>,
    /// Only physical or only digital Copies.
    #[serde(default)]
    kind: Vec<String>,
    /// The Discs' condition at least this good, a Discogs grade: P, F, G,
    /// G+, VG, VG+, NM or M.
    #[serde(default)]
    media_condition_min: Option<String>,
    /// The Discs' condition at most this good.
    #[serde(default)]
    media_condition_max: Option<String>,
    /// How its Discs were ripped: accurate, secure, suspect or not_ripped.
    #[serde(default)]
    rip_state: Vec<String>,
    /// The Release's genre, as Discogs has it (Rock, Jazz, …).
    #[serde(default)]
    genre: Vec<String>,
    /// The Release's country of release, an ISO 3166-1 code (JP, GB, …).
    #[serde(default)]
    country: Vec<String>,
    /// Released in this year or later.
    #[serde(default)]
    year_min: Option<i32>,
    /// Released in this year or earlier.
    #[serde(default)]
    year_max: Option<i32>,
    /// The Release's label, in part.
    #[serde(default)]
    label: Option<String>,
    /// The Release's catalogue number, in part.
    #[serde(default)]
    catalogue_number: Option<String>,
    /// The Release's barcode.
    #[serde(default)]
    barcode: Option<String>,
    /// Credited to these Artists (ids from list_artists).
    #[serde(default)]
    artist_id: Vec<i64>,
    /// With artist_id: credited on the Release (release) or on a Track
    /// (track). Left out, either.
    #[serde(default)]
    artist_role: Option<String>,
    /// The Release is linked to Discogs (true) or isn't (false).
    #[serde(default)]
    has_discogs: Option<bool>,
    /// The Release is linked to MusicBrainz (true) or isn't (false).
    #[serde(default)]
    has_musicbrainz: Option<bool>,
    /// The Release has files in a Media library (true) or hasn't (false).
    #[serde(default)]
    has_holdings: Option<bool>,
    /// The Release has a Medium of one of these Formats: cd, vinyl,
    /// cassette, dvd, blu_ray, digital_media or other.
    #[serde(default)]
    format: Vec<String>,
    /// The Release's type: album, single, ep, compilation, live,
    /// soundtrack or other.
    #[serde(default)]
    release_type: Vec<String>,
    /// The order: relevance (with q), title, artist, date, created_at,
    /// media_condition, sleeve_condition, location, collection, kind or
    /// rip_state. Conditions and rip states: worst first with asc.
    #[serde(default)]
    sort: Option<String>,
    /// asc or desc.
    #[serde(default)]
    order: Option<String>,
    /// Where to start, from a previous answer's `next`.
    #[serde(default)]
    offset: Option<u32>,
}

pub const LIST_COPIES: Tool = Tool {
    name: "list_copies",
    title: "List Copies",
    description: "List Copies, the CDs, records and Digital Copies the User may see, filtered \
        and sorted like the web app's Browse: by Collection, kind, Location, condition, rip \
        state, the Release's genre, \
        country, year, label, catalogue number, barcode or Artist. 50 at a time; pass `next` \
        as offset for more.",
    schema: schema::<CopyFilters>,
    effect: Effect::Reads,
    admin: false,
    raw_api: false,
    routes: &[("get", "/api/copies")],
    run: |call, arguments| Box::pin(list_copies(call, arguments)),
};

async fn list_copies(call: Call, given: Value) -> Result<Value, ToolError> {
    let filters: CopyFilters = arguments(given)?;
    let paging = Paging {
        offset: filters.offset,
    };
    let query = serde_json::to_value(&filters).map_err(ToolError::internal)?;
    let page = call.get("/api/copies", &paging.add_to(query)).await?;
    let copies = items(&page, "copies", |copy| copy_summary(&call, copy));
    Ok(paging.answer("copies", copies, &page["total"]))
}

#[derive(Deserialize, Serialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct ReleaseFilters {
    /// Words from a title, an Artist's name, a label, a genre, a catalogue
    /// number or a barcode.
    #[serde(default)]
    q: Option<String>,
    /// Only Releases with a Copy in these Collections.
    #[serde(default)]
    collection_id: Vec<i64>,
    /// The genre, as Discogs has it.
    #[serde(default)]
    genre: Vec<String>,
    /// The country of release, an ISO 3166-1 code.
    #[serde(default)]
    country: Vec<String>,
    /// Released in this year or later.
    #[serde(default)]
    year_min: Option<i32>,
    /// Released in this year or earlier.
    #[serde(default)]
    year_max: Option<i32>,
    /// The label, in part.
    #[serde(default)]
    label: Option<String>,
    /// The catalogue number, in part.
    #[serde(default)]
    catalogue_number: Option<String>,
    /// The barcode.
    #[serde(default)]
    barcode: Option<String>,
    /// Credited to these Artists.
    #[serde(default)]
    artist_id: Vec<i64>,
    /// With artist_id: on the Release (release) or on a Track (track).
    #[serde(default)]
    artist_role: Option<String>,
    /// Linked to Discogs (true) or not (false).
    #[serde(default)]
    has_discogs: Option<bool>,
    /// Linked to MusicBrainz (true) or not (false).
    #[serde(default)]
    has_musicbrainz: Option<bool>,
    /// With files in a Media library (true) or without (false).
    #[serde(default)]
    has_holdings: Option<bool>,
    /// With a Medium of one of these Formats: cd, vinyl, cassette, dvd,
    /// blu_ray, digital_media or other.
    #[serde(default)]
    format: Vec<String>,
    /// The Release's type: album, single, ep, compilation, live,
    /// soundtrack or other.
    #[serde(default)]
    release_type: Vec<String>,
    /// With a ripped Copy (true) or without (false).
    #[serde(default)]
    has_ripped_copy: Option<bool>,
    /// The order: relevance (with q), title, artist, date, created_at,
    /// original_date, packaging, country, status, copies (how many) or
    /// rip_state (the best among its Copies; worst first with asc).
    #[serde(default)]
    sort: Option<String>,
    /// asc or desc.
    #[serde(default)]
    order: Option<String>,
    /// Where to start, from a previous answer's `next`.
    #[serde(default)]
    offset: Option<u32>,
}

pub const LIST_RELEASES: Tool = Tool {
    name: "list_releases",
    title: "List Releases",
    description: "List Releases, the published editions Discurator knows, filtered and sorted: \
        by Collection, genre, country, year, label, catalogue number, barcode, Artist, links to \
        MusicBrainz and Discogs, and whether they have files or a ripped Copy. Each comes with \
        how many Copies the User may see. 50 at a time; pass `next` as offset for more.",
    schema: schema::<ReleaseFilters>,
    effect: Effect::Reads,
    admin: false,
    raw_api: false,
    routes: &[("get", "/api/releases")],
    run: |call, arguments| Box::pin(list_releases(call, arguments)),
};

async fn list_releases(call: Call, given: Value) -> Result<Value, ToolError> {
    let filters: ReleaseFilters = arguments(given)?;
    let paging = Paging {
        offset: filters.offset,
    };
    let query = serde_json::to_value(&filters).map_err(ToolError::internal)?;
    let page = call.get("/api/releases", &paging.add_to(query)).await?;
    let copies = page["copies"].as_array().cloned().unwrap_or_default();
    let releases = page["releases"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(i, release)| {
            let mut shaped = release_summary(&call, release);
            if let Some(counted) = copies.get(i) {
                shaped["copies"] = counted["count"].clone();
                if !counted["rip_state"].is_null() {
                    shaped["rip_state"] = counted["rip_state"].clone();
                }
            }
            shaped
        })
        .collect();
    Ok(paging.answer("releases", releases, &page["total"]))
}

#[derive(Deserialize, Serialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct ArtistFilters {
    /// Words from the Artist's name, in any of its forms.
    #[serde(default)]
    q: Option<String>,
    /// Which credits count: release (credited on a Release), any (on a
    /// Release or a Track), none (credited nowhere).
    #[serde(default)]
    credited: Option<String>,
    /// Only Artists credited on a Release with a Copy in these Collections.
    #[serde(default)]
    collection_id: Vec<i64>,
    /// Linked to MusicBrainz (true) or not (false).
    #[serde(default)]
    has_musicbrainz: Option<bool>,
    /// The order: relevance (with q), name, sort_name, releases,
    /// appears_on, copies or ripped (the share of its Copies).
    #[serde(default)]
    sort: Option<String>,
    /// asc or desc.
    #[serde(default)]
    order: Option<String>,
    /// Where to start, from a previous answer's `next`.
    #[serde(default)]
    offset: Option<u32>,
}

pub const LIST_ARTISTS: Tool = Tool {
    name: "list_artists",
    title: "List Artists",
    description: "List Artists, the performers and groups Releases and Tracks are credited to, \
        filtered and sorted, each with how many Releases it is credited on, appears on, and the \
        Copies and ripped Copies of them. 50 at a time; pass `next` as offset for more.",
    schema: schema::<ArtistFilters>,
    effect: Effect::Reads,
    admin: false,
    raw_api: false,
    routes: &[("get", "/api/artists")],
    run: |call, arguments| Box::pin(list_artists(call, arguments)),
};

async fn list_artists(call: Call, given: Value) -> Result<Value, ToolError> {
    let filters: ArtistFilters = arguments(given)?;
    let paging = Paging {
        offset: filters.offset,
    };
    let query = serde_json::to_value(&filters).map_err(ToolError::internal)?;
    let page = call.get("/api/artists", &paging.add_to(query)).await?;
    let counts = page["counts"].as_array().cloned().unwrap_or_default();
    let artists = page["artists"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(i, artist)| {
            let mut shaped = artist_summary(&call, artist);
            if let Some(counted) = counts.get(i) {
                shaped["releases"] = counted["releases"].clone();
                shaped["appears_on"] = counted["appears_on"].clone();
                shaped["copies"] = counted["copies"].clone();
                shaped["ripped"] = counted["ripped"].clone();
            }
            shaped
        })
        .collect();
    Ok(paging.answer("artists", artists, &page["total"]))
}

/// The items of a list answer under `name`, shaped.
fn items(page: &Value, name: &str, shape: impl Fn(&Value) -> Value) -> Vec<Value> {
    page[name]
        .as_array()
        .into_iter()
        .flatten()
        .map(shape)
        .collect()
}

// ---- one object -----------------------------------------------------------

pub const GET_RELEASE: Tool = Tool {
    name: "get_release",
    title: "Get a Release",
    description: "One Release in full: its title, Artist credit, date and Original date, \
        country, every label and catalogue number, barcode, genres, Packaging and what it comes \
        with, release status, and links to MusicBrainz and Discogs; its Media (the discs as \
        published) with their Tracks, lengths, ISRCs and Artist credits; its images' URLs; and \
        the Copies of it the User may see. `revision` is what it was read at.",
    schema: schema::<ById>,
    effect: Effect::Reads,
    admin: false,
    raw_api: false,
    routes: &[
        ("get", "/api/releases/{id}"),
        ("get", "/api/releases/{id}/images"),
        ("get", "/api/releases/{id}/copies"),
    ],
    run: |call, arguments| Box::pin(get_release(call, arguments)),
};

async fn get_release(call: Call, given: Value) -> Result<Value, ToolError> {
    let ById { id } = arguments(given)?;
    let (release, images, copies) = tokio::try_join!(
        call.read(format!("/api/releases/{id}")),
        call.read(format!("/api/releases/{id}/images")),
        call.read(format!("/api/releases/{id}/copies")),
    )?;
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
                    compact(json!({
                        "id": track["id"],
                        "position": track["position"],
                        "number": track["number"],
                        "title": text(&track["title"]),
                        "length_ms": track["length_ms"],
                        "isrcs": super::shape::listed(&track["isrcs"]),
                        "artist_credit": match &track["artist_credit"] {
                            Value::Null => Value::Null,
                            credited => credit(&call, credited),
                        },
                    }))
                })
                .collect();
            compact(json!({
                "id": medium["id"],
                "position": medium["position"],
                "title": match &medium["title"] {
                    Value::Null => Value::Null,
                    title => text(title),
                },
                "format": medium["format"],
                "disc_ids": medium["disc_ids"],
                "tracks": tracks,
            }))
        })
        .collect();
    let images: Vec<Value> = images["images"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|image| {
            compact(json!({
                "id": image["id"],
                "kind": image["kind"],
                "comment": image["comment"],
                "width": image["width"],
                "height": image["height"],
                "url": call.url(image["url"].as_str().unwrap_or_default()),
            }))
        })
        .collect();
    let copies = copies
        .as_array()
        .into_iter()
        .flatten()
        .map(|copy| copy_summary(&call, copy))
        .collect::<Vec<_>>();
    let mut answer = release_summary(&call, &release);
    let extra = compact(json!({
        "artist_credit": credit(&call, &release["artist_credit"]),
        "notes": release["notes"],
        "revision": release["revision"],
        "media": media,
        "images": images,
        "copies": copies,
    }));
    if let (Value::Object(answer), Value::Object(extra)) = (&mut answer, extra) {
        answer.extend(extra);
    }
    Ok(answer)
}

pub const GET_COPY: Tool = Tool {
    name: "get_copy",
    title: "Get a Copy",
    description: "One Copy in full: its Release in short, its Collection, its Location with the \
        path to it, its Discs with their conditions and rip states, the sleeve's condition and \
        type, its notes, and its Discogs state (the instance and folder it is in on Discogs, and \
        any pushes waiting or failed). `revision` is what it was read at.",
    schema: schema::<ById>,
    effect: Effect::Reads,
    admin: false,
    raw_api: false,
    routes: &[
        ("get", "/api/copies/{id}"),
        ("get", "/api/locations/{id}"),
        ("get", "/api/collections/{id}"),
    ],
    run: |call, arguments| Box::pin(get_copy(call, arguments)),
};

async fn get_copy(call: Call, given: Value) -> Result<Value, ToolError> {
    let ById { id } = arguments(given)?;
    let copy = call.read(format!("/api/copies/{id}")).await?;
    let held_in = call
        .read(format!("/api/collections/{}", copy["collection_id"]))
        .await?;
    let place = match copy["location_id"].as_i64() {
        Some(location_id) => location(
            &call,
            &call.read(format!("/api/locations/{location_id}")).await?,
        ),
        None => Value::Null,
    };
    let discs: Vec<Value> = copy["discs"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|disc| {
            compact(json!({
                "id": disc["id"],
                "position": disc["position"],
                "medium_id": disc["medium_id"],
                "format": disc["format"],
                "media_condition": disc["media_condition"],
                "missing": disc["missing"].as_bool().filter(|missing| *missing),
                "rip_state": disc["rip_state"],
            }))
        })
        .collect();
    let pushes: Vec<Value> = copy["discogs_pushes"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|push| {
            compact(json!({
                "id": push["id"],
                "kind": push["kind"],
                "state": push["state"],
                "waiting": push["waiting"],
                "error": push["error"],
                "problems": push["problems"],
            }))
        })
        .collect();
    let mut answer = copy_summary(&call, &copy);
    let extra = compact(json!({
        "collection": collection(&call, &held_in),
        "location": place,
        "sleeve_type": copy["sleeve_type"],
        "discs": discs,
        "media_libraries": copy["media_libraries"],
        "photos": copy["photo_count"],
        "discogs": compact(json!({
            "instance_id": copy["discogs_instance_id"],
            "folder": copy["discogs_folder_location"],
            "pushes": pushes,
        })),
        "revision": copy["revision"],
    }));
    if let (Value::Object(answer), Value::Object(extra)) = (&mut answer, extra) {
        answer.extend(extra);
    }
    Ok(answer)
}

pub const GET_ARTIST: Tool = Tool {
    name: "get_artist",
    title: "Get an Artist",
    description: "One Artist: its name in every form (the Original and its Variants), its sort \
        name, its links to MusicBrainz and Discogs, and the Releases credited to it, 50 at a \
        time (pass `next` as offset for more). `revision` is what it was read at.",
    schema: schema::<ArtistArguments>,
    effect: Effect::Reads,
    admin: false,
    raw_api: false,
    routes: &[("get", "/api/artists/{id}"), ("get", "/api/releases")],
    run: |call, arguments| Box::pin(get_artist(call, arguments)),
};

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct ArtistArguments {
    /// Its id, from a search or a list.
    id: i64,
    /// Where to start its Releases, from a previous answer's `next`.
    #[serde(default)]
    offset: Option<u32>,
}

async fn get_artist(call: Call, given: Value) -> Result<Value, ToolError> {
    let ArtistArguments { id, offset } = arguments(given)?;
    let paging = Paging { offset };
    let artist = call.read(format!("/api/artists/{id}")).await?;
    let releases = call
        .get(
            "/api/releases",
            &paging.add_to(json!({"artist_id": [id], "sort": "date", "order": "asc"})),
        )
        .await?;
    let shaped = items(&releases, "releases", |release| {
        release_summary(&call, release)
    });
    let mut answer = artist_summary(&call, &artist);
    answer["names"] = json!({
        "original": artist["name"]["original"],
        "variants": artist["name"]["variants"],
    });
    answer["revision"] = artist["revision"].clone();
    answer["releases"] = paging.answer("items", shaped, &releases["total"]);
    Ok(answer)
}

// ---- Collections and Locations -------------------------------------------

pub const LIST_COLLECTIONS: Tool = Tool {
    name: "list_collections",
    title: "List Collections",
    description: "The Collections the User may see: each a set of Copies owned by one User, with \
        its owner, how many Copies it has, and whether the User may view or edit it. Their ids \
        filter list_copies, list_releases and list_artists.",
    schema: schema::<Nothing>,
    effect: Effect::Reads,
    admin: false,
    raw_api: false,
    routes: &[("get", "/api/collections")],
    run: |call, arguments| Box::pin(list_collections(call, arguments)),
};

async fn list_collections(call: Call, given: Value) -> Result<Value, ToolError> {
    let Nothing {} = arguments(given)?;
    let collections = call.read("/api/collections").await?;
    let shaped = collections
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| collection(&call, c))
        .collect::<Vec<_>>();
    Ok(json!({"collections": shaped}))
}

pub const LIST_LOCATIONS: Tool = Tool {
    name: "list_locations",
    title: "List Locations",
    description: "Every Location, the physical places Copies are kept in, as a tree: each with \
        its children, how many Copies are in it (copies) and in it or inside it \
        (copies_inside). Locations are shared by every Collection.",
    schema: schema::<Nothing>,
    effect: Effect::Reads,
    admin: false,
    raw_api: false,
    routes: &[("get", "/api/locations")],
    run: |call, arguments| Box::pin(list_locations(call, arguments)),
};

async fn list_locations(call: Call, given: Value) -> Result<Value, ToolError> {
    let Nothing {} = arguments(given)?;
    let locations = call.read("/api/locations").await?;
    let all: Vec<Value> = locations.as_array().cloned().unwrap_or_default();
    fn children(call: &Call, all: &[Value], parent: &Value) -> Vec<Value> {
        all.iter()
            .filter(|location| &location["parent_id"] == parent)
            .map(|place| {
                let mut shaped = location(call, place);
                if let Value::Object(map) = &mut shaped {
                    map.remove("parent_id");
                    map.remove("path");
                }
                let inside = children(call, all, &place["id"]);
                if !inside.is_empty() {
                    shaped["children"] = Value::Array(inside);
                }
                shaped
            })
            .collect()
    }
    Ok(json!({"locations": children(&call, &all, &Value::Null)}))
}
