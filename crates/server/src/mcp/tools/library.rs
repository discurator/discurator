//! Reading Media libraries' Holdings (#517): the list #502's page shows.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    Effect, Tool, schema,
    shape::{Paging, compact, text},
};
use crate::mcp::{Call, ToolError, arguments};

#[derive(Deserialize, Serialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct HoldingFilters {
    /// The Media library, by its id.
    #[serde(skip_serializing)]
    media_library_id: i64,
    /// Words from the folder, title or album artist.
    #[serde(default)]
    q: Option<String>,
    /// Only those whose tags differ from the Release's (true) or don't.
    #[serde(default)]
    tags_differ: Option<bool>,
    /// Only those whose paths are out of date (true) or aren't.
    #[serde(default)]
    paths_out_of_date: Option<bool>,
    /// Only those with this Verdict: accurate, secure or suspect.
    #[serde(default)]
    verdict: Vec<String>,
    /// Only those with a track file in this format: flac, mp3, mp4,
    /// ogg_vorbis, opus or kept_as_is.
    #[serde(default)]
    format: Vec<String>,
    /// Only lossless (true) or lossy (false) ones.
    #[serde(default)]
    lossless: Option<bool>,
    /// Only those with no Copy (true) or with one.
    #[serde(default)]
    holding_only: Option<bool>,
    /// Only those with files the Agent can't write (true), as the last Scan
    /// found, or with none: their folders' permissions keep it from
    /// retagging, renaming or removing them.
    #[serde(default)]
    unwritable: Option<bool>,
    /// The order: folder, title, album_artist, year, size, created_at,
    /// verdict (worst first with asc) or file_state (what is to be done to
    /// its files; the most pressing first with desc).
    #[serde(default)]
    sort: Option<String>,
    /// asc or desc.
    #[serde(default)]
    order: Option<String>,
    /// Where to start, from a previous answer's `next`.
    #[serde(default)]
    offset: Option<u32>,
}

pub const LIST_LIBRARY_HOLDINGS: Tool = Tool {
    name: "list_library_holdings",
    title: "List a Media library's Holdings",
    description: "List the Holdings of one Media library (the files of a Release there), \
        filtered and sorted: each with its Release, folder, formats, whether its tags differ \
        from the Release's and its paths are out of date, its Rips' Verdict, the Copy its \
        files are, and how many of its files the Agent can't write. 50 at a time; pass `next` as offset for more.",
    schema: schema::<HoldingFilters>,
    effect: Effect::Reads,
    admin: false,
    raw_api: false,
    routes: &[("get", "/api/media-libraries/{id}/holdings")],
    run: |call, arguments| Box::pin(list_library_holdings(call, arguments)),
};

async fn list_library_holdings(call: Call, given: Value) -> Result<Value, ToolError> {
    let filters: HoldingFilters = arguments(given)?;
    let paging = Paging {
        offset: filters.offset,
    };
    let query = serde_json::to_value(&filters).map_err(ToolError::internal)?;
    let page = call
        .get(
            &format!("/api/media-libraries/{}/holdings", filters.media_library_id),
            &paging.add_to(query),
        )
        .await?;
    let holdings = page["holdings"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|holding| {
            compact(json!({
                "id": holding["id"],
                "release": compact(json!({
                    "id": holding["release_id"],
                    "title": text(&holding["title"]),
                    "artist": holding["artist_credit"]["display"],
                    "url": call.url(&format!("/releases/{}", holding["release_id"])),
                })),
                "folder": holding["folder"],
                "formats": holding["formats"],
                "lossless": holding["lossless"],
                "tags_differ": holding["tags_differ"],
                "paths_out_of_date": holding["paths_out_of_date"],
                "verdict": holding["verdict"],
                "not_verified": holding["not_verified"],
                "copy": holding["copy"],
                "holding_only": holding["holding_only"],
                "unwritable_files": holding["unwritable_files"],
                "url": call.url(&format!("/releases/{}", holding["release_id"])),
            }))
        })
        .collect();
    Ok(paging.answer("holdings", holdings, &page["total"]))
}
