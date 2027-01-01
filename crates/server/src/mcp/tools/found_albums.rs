//! Media libraries and their Found albums (#1094): what an agent needs to
//! help an Administrator through a Scan's review. Listing the libraries,
//! listing and reading Found albums, matching them again, choosing their
//! Release and Copy, confirming the ones given, and ignoring. All for an
//! Administrator, through the REST routes as every tool does. Nothing is
//! confirmed unless `confirm_found_albums` is called with its ids: there is no
//! "every strong one", so what is confirmed is what the person saw.

use axum::http::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::{
    Effect, Tool, schema,
    shape::{Paging, compact, listed},
};
use crate::mcp::{
    Answer, Call, ToolError, arguments,
    edit::{self, Change},
};

/// The most Found albums `confirm_found_albums` takes in one call.
pub const CONFIRM_AT_ONCE: usize = 50;

/// The most Found albums the other batch tools take in one call.
const BATCH_MAX: usize = 200;

/// A Media library's page in the web app.
fn library_url(call: &Call, id: &Value) -> String {
    call.url(&format!("/media-libraries/{id}"))
}

/// A Found album's Sheet in its library's review.
fn album_url(call: &Call, library: &Value, id: &Value) -> String {
    call.url(&format!("/media-libraries/{library}/scan?album={id}"))
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct Nothing {}

pub const LIST_MEDIA_LIBRARIES: Tool = Tool {
    name: "list_media_libraries",
    title: "List Media libraries",
    description: "The Media libraries: trees of audio files on an Agent's machine. Each with its \
        Agent (and whether it is online), its root, how many Holdings it has and their size, its \
        trash's size, its latest Scan, and how many Found albums wait for review (and how many of \
        those are strong matches). A Mirror `follows` another library: the server alone keeps its \
        files as that one's, so change that one instead; `behind` is what it still lacks, and \
        `problems` what an Administrator has to look at. For an Administrator.",
    schema: schema::<Nothing>,
    effect: Effect::Reads,
    admin: true,
    raw_api: false,
    routes: &[
        ("get", "/api/media-libraries"),
        ("get", "/api/agents"),
        ("get", "/api/media-libraries/{id}/found-albums"),
    ],
    run: |call, arguments| Box::pin(list_media_libraries(call, arguments)),
};

/// What a library follows, with its source by name; null for an ordinary
/// library.
fn follows(follows: &Value, libraries: &Value) -> Value {
    if follows.is_null() {
        return Value::Null;
    }
    let source = &follows["source_media_library_id"];
    let name = libraries
        .as_array()
        .into_iter()
        .flatten()
        .find(|library| &library["id"] == source)
        .map_or(Value::Null, |library| library["name"].clone());
    compact(json!({
        "kind": follows["kind"],
        "source": {"id": source, "name": name},
        "state": follows["state"],
        "behind": follows["behind"],
        "behind_since": follows["behind_since"],
        "problems": follows["problems"],
        "held_back": follows["held_back"],
        "same_machine": follows["same_agent"],
    }))
}

async fn list_media_libraries(call: Call, given: Value) -> Result<Value, ToolError> {
    let Nothing {} = arguments(given)?;
    let (libraries, agents) =
        tokio::try_join!(call.read("/api/media-libraries"), call.read("/api/agents"))?;
    let agent = |id: &Value| {
        agents
            .as_array()
            .into_iter()
            .flatten()
            .find(|agent| &agent["id"] == id)
            .map_or_else(
                || json!({"id": id}),
                |agent| {
                    compact(json!({
                        "id": id,
                        "name": agent["name"],
                        "online": agent["online"],
                    }))
                },
            )
    };
    let mut shaped = Vec::new();
    for library in libraries.as_array().into_iter().flatten() {
        let id = &library["id"];
        let path = format!("/api/media-libraries/{id}/found-albums");
        let all = json!({"state": "pending", "limit": 1});
        let strong = json!({"state": "pending", "strength": "strong", "limit": 1});
        let (waiting, strong) = tokio::try_join!(call.get(&path, &all), call.get(&path, &strong))?;
        shaped.push(compact(json!({
            "id": id,
            "name": library["name"],
            "agent": agent(&library["agent_id"]),
            "root_path": library["root_path"],
            "root_allowed": library["root_allowed"],
            "holdings": library["holding_count"],
            "holdings_size": library["holdings_size"],
            "holdings_with_unwritable_files": library["unwritable_holding_count"],
            "trash_size": library["trash_size"],
            "last_scan": library["last_scan"],
            "follows": follows(&library["follows"], &libraries),
            "found_albums_waiting": waiting["total"],
            "found_albums_waiting_strong": strong["total"],
            "url": library_url(&call, id),
        })));
    }
    Ok(json!({"media_libraries": shaped}))
}

#[derive(Deserialize, Serialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct FoundAlbumFilters {
    /// The Media library, by its id.
    #[serde(skip_serializing)]
    media_library_id: i64,
    /// Only those in this state: pending (waiting for review), confirmed
    /// or ignored. Left out, every state.
    #[serde(default)]
    state: Option<String>,
    /// Only those whose best suggestion is this strong: strong, good or
    /// weak; or none, those matching found nothing for.
    #[serde(default, skip_serializing)]
    strength: Option<String>,
    /// Text from the folder, title or album artist, or from the title or
    /// Artist of the Release it is proposed as.
    #[serde(default)]
    q: Option<String>,
    /// Where to start, from a previous answer's `next`.
    #[serde(default, skip_serializing)]
    offset: Option<u32>,
}

/// A suggestion as the tools give it.
fn suggestion(call: &Call, suggestion: &Value) -> Value {
    let release = &suggestion["release_id"];
    compact(json!({
        "source": suggestion["source"],
        "strength": suggestion["strength"],
        "matched_by": suggestion["matched_by"],
        "why": suggestion["why"],
        "title": suggestion["title"],
        "artist": suggestion["artist"],
        "track_count": suggestion["track_count"],
        "release_id": release,
        "musicbrainz_id": suggestion["musicbrainz_id"],
        "discogs_id": suggestion["discogs_id"],
        "url": if release.is_null() {
            Value::Null
        } else {
            json!(call.url(&format!("/releases/{release}")))
        },
    }))
}

/// A Release or Copy choice (or the proposal's), with the `url` of the
/// Release or Copy it names.
fn choice(call: &Call, choice: &Value) -> Value {
    if choice.is_null() {
        return Value::Null;
    }
    let mut shaped = compact(choice.clone());
    if let Some(release) = choice["release_id"].as_i64() {
        shaped["url"] = json!(call.url(&format!("/releases/{release}")));
    } else if let Some(copy) = choice["copy_id"].as_i64() {
        shaped["url"] = json!(call.url(&format!("/copies/{copy}")));
    }
    shaped
}

/// A Found album as a list shows it: what it is, its best suggestion and
/// what confirming it would do now.
fn found_album(call: &Call, album: &Value) -> Value {
    let id = &album["id"];
    let library = &album["media_library_id"];
    let suggestions = album["suggestions"].as_array();
    let proposal = &album["proposal"];
    compact(json!({
        "id": id,
        "media_library_id": library,
        "state": album["state"],
        "folder": album["folder"],
        "own_folder": album["own_folder"],
        "title": album["title"],
        "album_artist": album["album_artist"],
        "tracks": album["track_count"],
        "discs": album["disc_count"],
        "duration_ms": album["duration_ms"],
        "size": album["size"],
        "formats": album["formats"],
        "logs": album["logs"].as_array().map_or(0, Vec::len),
        "matched": album["matched"],
        "lookup_failed": album["lookup_failed"],
        "best": suggestions
            .and_then(|all| all.first())
            .map_or(Value::Null, |best| suggestion(call, best)),
        "suggestions": suggestions.map_or(0, Vec::len),
        "proposal": compact(json!({
            "release": choice(call, &proposal["release"]),
            "copy": choice(call, &proposal["copy"]),
            "strong": proposal["strong"],
        })),
        "release_chosen": !album["release_choice"].is_null(),
        "copy_chosen": !album["copy_choice"].is_null(),
        "holding_id": album["holding_id"],
        "copy_id": album["copy_id"],
        "confirmed_at": album["confirmed_at"],
        "url": album_url(call, library, id),
    }))
}

pub const LIST_FOUND_ALBUMS: Tool = Tool {
    name: "list_found_albums",
    title: "List Found albums",
    description: "List one Media library's Found albums: the albums its Scans found that no \
        Holding has, by folder. Filter by state (pending: waiting for review), by the strength of \
        the best suggestion (strong, good, weak, or none for those matching found nothing for), \
        and by words. Each with its folder, title and album artist from the tags, its tracks, \
        formats and size, its best suggestion and why, and its proposal: the Release and Copy \
        confirming it would make it now. 50 at a time; pass `next` as offset for more. For an \
        Administrator.",
    schema: schema::<FoundAlbumFilters>,
    effect: Effect::Reads,
    admin: true,
    raw_api: false,
    routes: &[("get", "/api/media-libraries/{id}/found-albums")],
    run: |call, arguments| Box::pin(list_found_albums(call, arguments)),
};

async fn list_found_albums(call: Call, given: Value) -> Result<Value, ToolError> {
    let filters: FoundAlbumFilters = arguments(given)?;
    let paging = Paging {
        offset: filters.offset,
    };
    let mut query = serde_json::to_value(&filters).map_err(ToolError::internal)?;
    match filters.strength.as_deref() {
        None => {}
        Some("none") => query["suggested"] = json!(false),
        Some(strength) => query["strength"] = json!(strength),
    }
    let page = call
        .get(
            &format!(
                "/api/media-libraries/{}/found-albums",
                filters.media_library_id
            ),
            &paging.add_to(query),
        )
        .await?;
    let albums = page["found_albums"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|album| found_album(&call, album))
        .collect();
    Ok(paging.answer("found_albums", albums, &page["total"]))
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct FoundAlbumArguments {
    /// The Found album's id.
    id: i64,
}

/// A track's tags (`[{name, value}]`) as an object: each name once, with
/// its value, or its values when it has several.
fn tags(tags: &Value) -> Value {
    let mut by_name: Map<String, Value> = Map::new();
    for tag in tags.as_array().into_iter().flatten() {
        let (Some(name), value) = (tag["name"].as_str(), &tag["value"]) else {
            continue;
        };
        match by_name.get_mut(name) {
            None => {
                by_name.insert(name.to_owned(), value.clone());
            }
            Some(Value::Array(values)) => values.push(value.clone()),
            Some(first) => *first = json!([first.clone(), value.clone()]),
        }
    }
    Value::Object(by_name)
}

/// What a rip log claims, in short: its engine, drive and offset, its
/// disc ID, and each track's test and copy CRCs agreeing, errors and
/// AccurateRip.
fn log(found: &Value) -> Value {
    let log = &found["log"];
    let tracks: Vec<Value> = log["tracks"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|track| {
            let test = &track["test_crc"];
            compact(json!({
                "number": track["number"],
                "copy_crc": track["copy_crc"],
                "test_matches_copy": if test.is_null() || track["copy_crc"].is_null() {
                    Value::Null
                } else {
                    json!(test == &track["copy_crc"])
                },
                "errors": track["errors"],
                "accuraterip": track["accuraterip"]["accurate"],
                "accuraterip_confidence": track["accuraterip"]["confidence"],
            }))
        })
        .collect();
    compact(json!({
        "path": found["path"],
        "disc_id": found["disc_id"],
        "engine": log["engine"],
        "engine_version": log["engine_version"],
        "drive": log["drive"],
        "read_offset": log["read_offset"],
        "range": log["range"],
        "tracks": tracks,
    }))
}

pub const GET_FOUND_ALBUM: Tool = Tool {
    name: "get_found_album",
    title: "Get a Found album",
    description: "One Found album: its tracks by disc and number, each with its tags, length and \
        audio properties; its cover and Extra files; what its rip logs claim (disc ID, CRCs, \
        AccurateRip); every suggestion matching made, with why; and its proposal, the Release and \
        Copy confirming it would make it now. Compare it with a suggested Release from \
        get_release before confirming. For an Administrator.",
    schema: schema::<FoundAlbumArguments>,
    effect: Effect::Reads,
    admin: true,
    raw_api: false,
    routes: &[("get", "/api/found-albums/{id}")],
    run: |call, arguments| Box::pin(get_found_album(call, arguments)),
};

async fn get_found_album(call: Call, given: Value) -> Result<Value, ToolError> {
    let FoundAlbumArguments { id } = arguments(given)?;
    let album = call.read(format!("/api/found-albums/{id}")).await?;
    let mut answer = found_album(&call, &album);
    answer["suggestions"] = json!(
        album["suggestions"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|one| suggestion(&call, one))
            .collect::<Vec<_>>()
    );
    answer["logs"] = listed(&json!(
        album["logs"]
            .as_array()
            .into_iter()
            .flatten()
            .map(log)
            .collect::<Vec<_>>()
    ));
    let (mut tracks, mut others) = (Vec::new(), Vec::new());
    for file in album["files"].as_array().into_iter().flatten() {
        if file["kind"] == "track" {
            tracks.push(compact(json!({
                "path": file["path"],
                "disc": file["disc"],
                "track": file["track"],
                "duration_ms": file["duration_ms"],
                "format": file["audio_format"],
                "lossless": file["lossless"],
                "sample_rate": file["sample_rate"],
                "bits_per_sample": file["bits_per_sample"],
                "channels": file["channels"],
                "bitrate_kbps": file["bitrate_kbps"],
                "size": file["size"],
                "writable": file["writable"],
                "tags": tags(&file["tags"]),
            })));
        } else {
            others.push(compact(json!({
                "path": file["path"],
                "kind": file["kind"],
                "size": file["size"],
                "writable": file["writable"],
            })));
        }
    }
    answer["tracks"] = json!(tracks);
    answer["other_files"] = listed(&json!(others));
    Ok(compact(answer))
}

/// Which of a library's Found albums.
#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct MatchArguments {
    /// The Media library, by its id.
    media_library_id: i64,
    /// These of its Found albums, by id. Leave it out for every one
    /// waiting for review.
    #[serde(default)]
    ids: Option<Vec<i64>>,
}

pub const MATCH_FOUND_ALBUMS: Tool = Tool {
    name: "match_found_albums",
    title: "Match Found albums again",
    description: "Match a Media library's Found albums again, in the background: those given, or \
        every one waiting for review. Their suggestions are forgotten and the Releases here, \
        MusicBrainz and Discogs are asked again (after Releases were added, say, or a source \
        failed). A Release or Copy chosen for one is kept. Until it is matched, an album has no \
        suggestion: list_found_albums shows `matched`. Thousands take hours, at the sources' \
        pace. For an Administrator.",
    schema: schema::<MatchArguments>,
    effect: Effect::Changes {
        destructive: false,
        idempotent: false,
    },
    admin: true,
    raw_api: false,
    routes: &[("post", "/api/media-libraries/{id}/found-albums/match")],
    run: |call, arguments| Box::pin(match_found_albums(call, arguments)),
};

async fn match_found_albums(call: Call, given: Value) -> Result<Value, ToolError> {
    let MatchArguments {
        media_library_id,
        ids,
    } = arguments(given)?;
    let answer = call
        .post(
            &format!("/api/media-libraries/{media_library_id}/found-albums/match"),
            &compact(json!({"ids": ids})),
        )
        .await?;
    Ok(json!({
        "matching": answer["count"],
        "url": call.url(&format!("/media-libraries/{media_library_id}/scan")),
    }))
}

/// The Release a Found album is confirmed as.
#[derive(Deserialize, Serialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(tag = "from", rename_all = "snake_case", deny_unknown_fields)]
enum ReleaseChoice {
    /// A Release here.
    Release { release_id: i64 },
    /// The Release linked to this MusicBrainz release, created from it if
    /// there is none.
    Musicbrainz { musicbrainz_id: String },
    /// The Release linked to this Discogs release, created from it if
    /// there is none.
    Discogs { discogs_id: i64 },
    /// A new Release made from the files' tags.
    Tags,
}

/// What a Found album's files are, besides a Holding.
#[derive(Deserialize, Serialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum CopyChoice {
    /// The files of this physical Copy of the Release.
    FilesOfCopy { copy_id: i64 },
    /// A new Digital Copy in this Collection.
    NewDigitalCopy { collection_id: i64 },
    /// A Holding with no Copy.
    HoldingOnly,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct ChooseArguments {
    /// The Media library, by its id.
    media_library_id: i64,
    /// Its Found albums waiting for review, by id.
    ids: Vec<i64>,
    /// The Release to confirm them as. Leave it out to keep each one's;
    /// null to go back to each one's best suggestion.
    #[serde(default, deserialize_with = "edit::given")]
    #[schemars(with = "Option<ReleaseChoice>")]
    release: Change<ReleaseChoice>,
    /// What their files are. Leave it out to keep each one's; null to go
    /// back to each one's proposal.
    #[serde(default, deserialize_with = "edit::given")]
    #[schemars(with = "Option<CopyChoice>")]
    copy: Change<CopyChoice>,
}

pub const CHOOSE_FOR_FOUND_ALBUMS: Tool = Tool {
    name: "choose_for_found_albums",
    title: "Choose for Found albums",
    description: "Set the Release and Copy that Found albums waiting for review are confirmed as, \
        over their suggestions and proposals: a Release here, a MusicBrainz or Discogs release \
        (created when confirmed if none is linked to it), or one made from the tags; and the files \
        of a physical Copy, a new Digital Copy in a Collection, or a Holding only. A field left \
        out keeps each album's own choice; null goes back to the suggestion or proposal. \
        Confirms nothing. Answers each album as it is now. For an Administrator.",
    schema: schema::<ChooseArguments>,
    effect: Effect::Changes {
        destructive: false,
        idempotent: true,
    },
    admin: true,
    raw_api: false,
    routes: &[("post", "/api/media-libraries/{id}/found-albums/choose")],
    run: |call, arguments| Box::pin(choose_for_found_albums(call, arguments)),
};

async fn choose_for_found_albums(call: Call, given: Value) -> Result<Value, ToolError> {
    let asked: ChooseArguments = arguments(given)?;
    if asked.ids.is_empty() {
        return Err(ToolError::bad_request("say which Found albums: ids"));
    }
    if asked.ids.len() > BATCH_MAX {
        return Err(ToolError::bad_request(format!(
            "at most {BATCH_MAX} Found albums at a time"
        )));
    }
    if asked.release.is_none() && asked.copy.is_none() {
        return Err(ToolError::bad_request(
            "say what to choose: release, copy or both (null goes back to the proposal)",
        ));
    }
    let mut body = json!({"ids": asked.ids});
    edit::apply(&mut body, "release", &asked.release);
    edit::apply(&mut body, "copy", &asked.copy);
    let chosen = call
        .post(
            &format!(
                "/api/media-libraries/{}/found-albums/choose",
                asked.media_library_id
            ),
            &body,
        )
        .await?;
    let albums: Vec<Value> = chosen
        .as_array()
        .into_iter()
        .flatten()
        .map(|album| found_album(&call, album))
        .collect();
    Ok(json!({"found_albums": albums}))
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct ConfirmArguments {
    /// The Media library, by its id.
    media_library_id: i64,
    /// The Found albums to confirm, by id: at most 50, and only those the
    /// User asked for.
    ids: Vec<i64>,
}

pub const CONFIRM_FOUND_ALBUMS: Tool = Tool {
    name: "confirm_found_albums",
    title: "Confirm Found albums",
    description: "Confirm the Found albums given (at most 50), each as its proposal says: it \
        creates a Holding of the album's files as they are, nothing on the disk changing, and may \
        create a Release (from MusicBrainz, Discogs or the tags) and a Digital Copy. Confirm only \
        the albums the User asked you to, after showing them what each would become; never \
        every strong one by yourself. Each is confirmed on its own: one that can't be (no Release \
        to go by, its files another Holding's) is skipped, saying why. Answers what each became. \
        For an Administrator.",
    schema: schema::<ConfirmArguments>,
    effect: Effect::Changes {
        destructive: false,
        idempotent: false,
    },
    admin: true,
    raw_api: false,
    routes: &[("post", "/api/media-libraries/{id}/found-albums/confirm")],
    run: |call, arguments| Box::pin(confirm_found_albums(call, arguments)),
};

async fn confirm_found_albums(call: Call, given: Value) -> Result<Value, ToolError> {
    let ConfirmArguments {
        media_library_id,
        ids,
    } = arguments(given)?;
    if ids.is_empty() {
        return Err(ToolError::bad_request(
            "say which Found albums to confirm: ids",
        ));
    }
    if ids.len() > CONFIRM_AT_ONCE {
        return Err(ToolError::bad_request(format!(
            "at most {CONFIRM_AT_ONCE} Found albums at a time"
        )));
    }
    let done = call
        .post(
            &format!("/api/media-libraries/{media_library_id}/found-albums/confirm"),
            &json!({"ids": ids}),
        )
        .await?;
    let confirmed: Vec<Value> = done["confirmed"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|one| {
            let release = &one["release_id"];
            let copy = &one["copy_id"];
            compact(json!({
                "found_album_id": one["found_album_id"],
                "holding_id": one["holding_id"],
                "release": {
                    "id": release,
                    "created": one["release_created"],
                    "url": call.url(&format!("/releases/{release}")),
                },
                "copy": if copy.is_null() {
                    Value::Null
                } else {
                    json!({
                        "id": copy,
                        "created": one["copy_created"],
                        "url": call.url(&format!("/copies/{copy}")),
                    })
                },
                "check_job_id": one["check_job_id"],
            }))
        })
        .collect();
    Ok(json!({
        "confirmed": confirmed,
        "skipped": done["skipped"],
    }))
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct IdsArguments {
    /// The Found albums, by id: at most 200.
    ids: Vec<i64>,
}

pub const IGNORE_FOUND_ALBUMS: Tool = Tool {
    name: "ignore_found_albums",
    title: "Ignore Found albums",
    description: "Ignore Found albums: they stop waiting for review, and later Scans keep them \
        ignored until they are un-ignored. Nothing on the disk changes. A confirmed one can't be. \
        Answers those ignored and those that failed, with why. For an Administrator.",
    schema: schema::<IdsArguments>,
    effect: Effect::Changes {
        destructive: false,
        idempotent: true,
    },
    admin: true,
    raw_api: false,
    routes: &[("post", "/api/found-albums/{id}/ignore")],
    run: |call, arguments| Box::pin(set_ignored(call, arguments, "ignore")),
};

pub const UNIGNORE_FOUND_ALBUMS: Tool = Tool {
    name: "unignore_found_albums",
    title: "Un-ignore Found albums",
    description: "Un-ignore Found albums: they wait for review again (and are matched, if they \
        weren't). Answers those un-ignored and those that failed, with why. For an Administrator.",
    schema: schema::<IdsArguments>,
    effect: Effect::Changes {
        destructive: false,
        idempotent: true,
    },
    admin: true,
    raw_api: false,
    routes: &[("post", "/api/found-albums/{id}/unignore")],
    run: |call, arguments| Box::pin(set_ignored(call, arguments, "unignore")),
};

/// `POST /api/found-albums/{id}/<action>` for each one given, on its own.
async fn set_ignored(call: Call, given: Value, action: &str) -> Result<Value, ToolError> {
    let IdsArguments { ids } = arguments(given)?;
    if ids.is_empty() {
        return Err(ToolError::bad_request("say which Found albums: ids"));
    }
    if ids.len() > BATCH_MAX {
        return Err(ToolError::bad_request(format!(
            "at most {BATCH_MAX} Found albums at a time"
        )));
    }
    let (mut done, mut failed) = (Vec::new(), Vec::new());
    for id in ids {
        let path = format!("/api/found-albums/{id}/{action}");
        match call
            .request(Method::POST, &path, None, None, None)
            .await
            .and_then(Answer::ok)
        {
            Ok(album) => done.push(found_album(&call, &album)),
            Err(error) => failed.push(json!({"id": id, "error": error.into_value()})),
        }
    }
    let name = if action == "ignore" {
        "ignored"
    } else {
        "unignored"
    };
    Ok(json!({name: done, "failed": failed}))
}
