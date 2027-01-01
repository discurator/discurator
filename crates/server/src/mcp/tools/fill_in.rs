//! The Fill-in pull (#869, #871; ADR 0020): filling chosen empty fields of
//! many Releases or Artists from their Snapshots, in the background, through
//! `/api/fill-in-pull` as every tool goes through the REST routes. It never
//! replaces a value that's there, and the whole run is one Change set, which
//! undo_change_set takes.

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{Effect, Tool, schema, shape::compact};
use crate::mcp::{Call, ToolError, arguments};

/// Which Releases or Artists to fill in.
#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct Selection {
    /// These, by id.
    #[serde(default)]
    ids: Option<Vec<i64>>,
    /// Every one the list's filters match, as list_releases or list_artists
    /// takes them, without limit and offset. Leave both ids and filter out
    /// for every one.
    #[serde(default)]
    filter: Option<Map<String, Value>>,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct FillInArguments {
    /// The Releases to fill in.
    #[serde(default)]
    releases: Option<Selection>,
    /// The Artists to fill in.
    #[serde(default)]
    artists: Option<Selection>,
    /// For each Release field to fill, where from: musicbrainz, discogs, or
    /// for labels, genres and isrcs, combine. The fields: date, labels,
    /// barcode, country, genres, release_type, packaging, comes_with,
    /// status, original_date, isrcs.
    #[serde(default)]
    release_fields: Option<Map<String, Value>>,
    /// For each Artist field to fill, where from (musicbrainz or discogs):
    /// artist_type, area, country, begin_date, end_date, disambiguation.
    #[serde(default)]
    artist_fields: Option<Map<String, Value>>,
    /// Fetch each one's Snapshots again first, at the sources' pace (slow:
    /// thousands take hours), which ISRCs and Artists made by an import
    /// need. False by default: only the Snapshots kept are read.
    #[serde(default)]
    fetch_again: Option<bool>,
    /// Only say what it would do: per field and source, how many it would
    /// fill, how many have a value (left alone), aren't linked, or have no
    /// Snapshot kept. Changes nothing.
    #[serde(default)]
    preview: Option<bool>,
    /// Instead of the rest: carry the last run on from where it stopped (by a
    /// User, a refused Discogs token, a restart), into the same Change
    /// set.
    #[serde(default)]
    carry_on: Option<bool>,
}

pub const FILL_IN_PULL: Tool = Tool {
    name: "fill_in_pull",
    title: "Fill in Releases or Artists",
    description: "Fill the chosen fields of many Releases or Artists where they are empty, each \
        from what MusicBrainz or Discogs said (the Snapshots kept), or for labels, genres and \
        ISRCs combine theirs after the Release's own. A field with a value is left alone. Runs in \
        the background, one at a time for the household, as one Change set that undo_change_set \
        reverses. Try `preview: true` first: it says how many each field would fill. Answers \
        the run as it starts; follow it with get_fill_in_pull.",
    schema: schema::<FillInArguments>,
    effect: Effect::Changes {
        destructive: false,
        idempotent: false,
    },
    admin: false,
    raw_api: false,
    routes: &[
        ("post", "/api/fill-in-pull"),
        ("post", "/api/fill-in-pull/preview"),
        ("post", "/api/fill-in-pull/resume"),
    ],
    run: |call, arguments| Box::pin(fill_in_pull(call, arguments)),
};

fn selection(selection: Option<Selection>) -> Value {
    match selection {
        None => Value::Null,
        Some(selection) => {
            let mut filter = selection.filter;
            if let Some(filter) = &mut filter {
                filter.remove("limit");
                filter.remove("offset");
            }
            compact(json!({"ids": selection.ids, "filter": filter}))
        }
    }
}

/// A run as the tools answer it.
fn run(run: &Value) -> Value {
    if run.is_null() {
        return Value::Null;
    }
    compact(json!({
        "state": run["state"],
        "stopped_by": run["stopped_by"],
        "started_by": run["started_by"],
        "started_at": run["started_at"],
        "finished_at": run["finished_at"],
        "release_fields": run["release_fields"],
        "artist_fields": run["artist_fields"],
        "fetch_again": run["fetch_again"],
        "total": run["total"],
        "done": run["done"],
        "filled": run["filled"],
        "unchanged": run["unchanged"],
        "skipped": run["skipped"],
        "failed": run["failed"],
        "field_results": run["field_results"],
        "skipped_and_failed": run["items"],
        "change_set_id": run["change_set_id"],
        "error": run["error"],
    }))
}

async fn fill_in_pull(call: Call, given: Value) -> Result<Value, ToolError> {
    let asked: FillInArguments = arguments(given)?;
    if asked.carry_on == Some(true) {
        let resumed = call.post("/api/fill-in-pull/resume", &json!({})).await?;
        return Ok(json!({"run": run(&resumed)}));
    }
    if asked.releases.is_none() && asked.artists.is_none() {
        return Err(ToolError::bad_request(
            "say which to fill in: releases, artists or both (each {} for every one)",
        ));
    }
    let body = compact(json!({
        "releases": selection(asked.releases),
        "artists": selection(asked.artists),
        "release_fields": asked.release_fields,
        "artist_fields": asked.artist_fields,
        "fetch_again": asked.fetch_again,
    }));
    if asked.preview == Some(true) {
        let preview = call.post("/api/fill-in-pull/preview", &body).await?;
        return Ok(compact(json!({
            "releases": preview["releases"],
            "artists": preview["artists"],
            "fields": preview["fields"],
            "discogs_account": preview["discogs_account"],
            "running": run(&preview["running"]),
        })));
    }
    let started = call.post("/api/fill-in-pull", &body).await?;
    Ok(json!({"run": run(&started)}))
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct NoArguments {}

pub const GET_FILL_IN_PULL: Tool = Tool {
    name: "get_fill_in_pull",
    title: "Get the Fill-in pull",
    description: "The latest Fill-in pull: how far it is (done of total), what each Release or \
        Artist came to (filled, unchanged, skipped, failed), how many each field filled, the \
        skipped and failed ones with why, and its change_set_id to undo it. null before the \
        first.",
    schema: schema::<NoArguments>,
    effect: Effect::Reads,
    admin: false,
    raw_api: false,
    routes: &[("get", "/api/fill-in-pull")],
    run: |call, arguments| Box::pin(get_fill_in_pull(call, arguments)),
};

async fn get_fill_in_pull(call: Call, given: Value) -> Result<Value, ToolError> {
    let _: NoArguments = arguments(given)?;
    let latest = call.get("/api/fill-in-pull", &json!({})).await?;
    Ok(json!({"run": run(&latest["pull"])}))
}
