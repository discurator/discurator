//! The tools that look outside Discurator (#462): MusicBrainz, Discogs, and
//! a barcode's lookup, as Add does it.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    Effect, Tool, schema,
    shape::{Paging, compact, copy_summary, release_summary},
};
use crate::mcp::{Call, ToolError, arguments};

#[derive(Deserialize, Serialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct SourceSearch {
    /// Words to search for: a title, an artist, or both.
    #[serde(default)]
    q: Option<String>,
    /// A barcode, in any of its forms.
    #[serde(default)]
    barcode: Option<String>,
    /// A catalogue number.
    #[serde(default)]
    catalogue_number: Option<String>,
    /// Where to start, from a previous answer's `next`.
    #[serde(default)]
    offset: Option<u32>,
}

#[derive(Deserialize, Serialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct DiscogsSearch {
    /// Words to search for: a title, an artist, or both.
    #[serde(default)]
    q: Option<String>,
    /// A barcode, in any of its forms.
    #[serde(default)]
    barcode: Option<String>,
    /// A catalogue number.
    #[serde(default)]
    catalogue_number: Option<String>,
    /// The Collection whose Discogs account to search with (Discogs needs a
    /// token). Left out, the first linked Collection the User may see.
    #[serde(default)]
    collection_id: Option<i64>,
    /// Where to start, from a previous answer's `next`.
    #[serde(default)]
    offset: Option<u32>,
}

pub const SEARCH_MUSICBRAINZ: Tool = Tool {
    name: "search_musicbrainz",
    title: "Search MusicBrainz",
    description: "Search MusicBrainz's releases by words, barcode or catalogue number. Each \
        comes with its MusicBrainz id, title, artist, date, country, labels and catalogue \
        numbers, barcode and media, and release_id when a Release in Discurator is linked to it \
        already. MusicBrainz is asked at its own pace, so this can take a few seconds.",
    schema: schema::<SourceSearch>,
    effect: Effect::Reads,
    admin: false,
    raw_api: false,
    routes: &[("get", "/api/musicbrainz/releases")],
    run: |call, arguments| Box::pin(search_musicbrainz(call, arguments)),
};

async fn search_musicbrainz(call: Call, given: Value) -> Result<Value, ToolError> {
    let search: SourceSearch = arguments(given)?;
    let paging = Paging {
        offset: search.offset,
    };
    let query = serde_json::to_value(&search).map_err(ToolError::internal)?;
    let page = call
        .get("/api/musicbrainz/releases", &paging.add_to(query))
        .await?;
    let releases = page["releases"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|release| musicbrainz_release(&call, release))
        .collect();
    Ok(paging.answer("releases", releases, &page["total"]))
}

/// A MusicBrainz release, in short.
fn musicbrainz_release(call: &Call, release: &Value) -> Value {
    let labels: Vec<Value> = release["labels"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|label| {
            compact(json!({"name": label["name"], "catalogue_number": label["catalogue_number"]}))
        })
        .collect();
    let media: Vec<Value> = release["media"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|medium| compact(json!({"format": medium["format"], "tracks": medium["track_count"]})))
        .collect();
    let id = release["id"].as_str().unwrap_or_default();
    compact(json!({
        "musicbrainz_id": id,
        "title": release["title"],
        "artist": release["artist"],
        "date": release["date"],
        "country": release["country"],
        "status": release["status"],
        "disambiguation": release["disambiguation"],
        "barcode": release["barcode"],
        "labels": labels,
        "media": media,
        "release_id": release["release_id"],
        "release_url": release["release_id"].as_i64().map(|id| call.url(&format!("/releases/{id}"))),
        "musicbrainz_url": format!("https://musicbrainz.org/release/{id}"),
    }))
}

pub const SEARCH_DISCOGS: Tool = Tool {
    name: "search_discogs",
    title: "Search Discogs",
    description: "Search Discogs' releases by words, barcode or catalogue number, with a linked \
        Collection's Discogs account. Each comes with its Discogs id, title, year, country, \
        formats, labels, catalogue number, barcodes and genres, and release_id when a Release in \
        Discurator is linked to it already.",
    schema: schema::<DiscogsSearch>,
    effect: Effect::Reads,
    admin: false,
    raw_api: false,
    routes: &[("get", "/api/discogs/releases")],
    run: |call, arguments| Box::pin(search_discogs(call, arguments)),
};

async fn search_discogs(call: Call, given: Value) -> Result<Value, ToolError> {
    let search: DiscogsSearch = arguments(given)?;
    let paging = Paging {
        offset: search.offset,
    };
    let query = serde_json::to_value(&search).map_err(ToolError::internal)?;
    let page = call
        .get("/api/discogs/releases", &paging.add_to(query))
        .await?;
    let releases = page["releases"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|release| discogs_release(&call, release))
        .collect();
    Ok(paging.answer("releases", releases, &page["total"]))
}

/// A Discogs release, in short.
fn discogs_release(call: &Call, release: &Value) -> Value {
    let id = &release["id"];
    compact(json!({
        "discogs_id": id,
        "title": release["title"],
        "year": release["year"],
        "country": release["country"],
        "formats": release["formats"],
        "labels": release["labels"],
        "catalogue_number": release["catalogue_number"],
        "barcodes": release["barcodes"],
        "genres": release["genres"],
        "release_id": release["release_id"],
        "release_url": release["release_id"].as_i64().map(|id| call.url(&format!("/releases/{id}"))),
        "discogs_url": format!("https://www.discogs.com/release/{id}"),
    }))
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct BarcodeArguments {
    /// The barcode: a UPC or EAN, spaces and dashes ignored.
    barcode: String,
    /// The Collection a Copy would go in (from list_collections): its
    /// Discogs account is what Discogs is asked with.
    collection_id: i64,
}

pub const LOOKUP_BARCODE: Tool = Tool {
    name: "lookup_barcode",
    title: "Look up a barcode",
    description: "What Add does with a barcode: the Releases already in Discurator with it (and \
        the User's Copies of them), then MusicBrainz's and Discogs' releases with it, each with \
        the Release linked to it when there is one. Use it before adding a Copy, so the Copy \
        goes onto the right Release. A source that fails is reported in its place, with the \
        others' results.",
    schema: schema::<BarcodeArguments>,
    effect: Effect::Reads,
    admin: false,
    raw_api: false,
    routes: &[
        ("get", "/api/barcodes/{barcode}"),
        ("get", "/api/barcodes/{barcode}/musicbrainz"),
        ("get", "/api/barcodes/{barcode}/discogs"),
    ],
    run: |call, arguments| Box::pin(lookup_barcode(call, arguments)),
};

async fn lookup_barcode(call: Call, given: Value) -> Result<Value, ToolError> {
    let BarcodeArguments {
        barcode,
        collection_id,
    } = arguments(given)?;
    let barcode: String = barcode
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect();
    if barcode.is_empty() || !barcode.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err(ToolError::bad_request("a barcode is digits"));
    }
    let query = json!({"collection_id": collection_id});
    let here = call
        .get(&format!("/api/barcodes/{barcode}"), &query)
        .await?;
    let on_musicbrainz = format!("/api/barcodes/{barcode}/musicbrainz");
    let on_discogs = format!("/api/barcodes/{barcode}/discogs");
    let (musicbrainz, discogs) = tokio::join!(
        call.get(&on_musicbrainz, &query),
        call.get(&on_discogs, &query),
    );
    let known = |found: &Value| -> Vec<Value> {
        found["releases"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|known| {
                let mut release = release_summary(&call, &known["release"]);
                release["matched_by"] = known["matched_by"].clone();
                release["copies"] = Value::Array(
                    known["copies"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|copy| copy_summary(&call, copy))
                        .collect(),
                );
                release
            })
            .collect()
    };
    let source = |answer: Result<Value, ToolError>, shape: &dyn Fn(&Value) -> Value| match answer {
        Ok(found) => json!({
            "candidates": found["candidates"].as_array().into_iter().flatten().map(shape).collect::<Vec<_>>(),
            "truncated": found["truncated"],
            "releases": known(&found),
        }),
        Err(error) => json!({"error": error.into_value()}),
    };
    Ok(json!({
        "barcode": here["barcode"],
        "forms": here["forms"],
        "in_discurator": known(&here),
        "musicbrainz": source(musicbrainz, &|release| musicbrainz_release(&call, release)),
        "discogs": source(discogs, &|release| discogs_release(&call, release)),
    }))
}
