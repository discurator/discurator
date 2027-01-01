//! Link searches and Suggested links (#701; ADR 0014): starting a search
//! and following it, reviewing what it found, and linking or dismissing,
//! through the REST routes as every tool does. Nothing is linked unless a
//! tool that links is called; the instructions say to call it only when
//! asked.

use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    Effect, Tool, schema,
    shape::{Paging, artist_summary, compact, release_summary},
};
use crate::mcp::{Call, ToolError, arguments};

/// Which Releases or Artists to search.
#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct Selection {
    /// These, by id.
    #[serde(default)]
    ids: Option<Vec<i64>>,
    /// Every one the list's filters match, as list_releases or list_artists
    /// takes them (q, has_musicbrainz, has_discogs, collection_id, …),
    /// without limit and offset. Leave both ids and filter out for every
    /// one.
    #[serde(default)]
    filter: Option<serde_json::Map<String, Value>>,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct StartArguments {
    /// The Releases to search. Only those linked to exactly one of
    /// MusicBrainz and Discogs are, for the other.
    #[serde(default)]
    releases: Option<Selection>,
    /// The Artists to search, likewise.
    #[serde(default)]
    artists: Option<Selection>,
    /// Where to look: musicbrainz, discogs, or either (the default: the
    /// source each lacks). Discogs is asked with your own Discogs account.
    #[serde(default)]
    source: Option<String>,
    /// Also search those with a Suggested link waiting already.
    #[serde(default)]
    search_again: Option<bool>,
    /// Also search those dismissed as having no match (they stay
    /// dismissed).
    #[serde(default)]
    include_dismissed: Option<bool>,
}

pub const START_LINK_SEARCH: Tool = Tool {
    name: "start_link_search",
    title: "Start a Link search",
    description: "Start a Link search: for the chosen Releases and Artists that are linked to one \
        of MusicBrainz and Discogs but not the other, look for their entry in the other, in the \
        background. It links nothing: what it finds waits as Suggested links (list_suggested_links). \
        One runs at a time for the household, and thousands take hours, at the sources' pace. \
        Answers the search as it starts; follow it with get_link_search.",
    schema: schema::<StartArguments>,
    effect: Effect::Changes {
        destructive: false,
        idempotent: false,
    },
    admin: false,
    raw_api: false,
    routes: &[("post", "/api/link-search")],
    run: |call, arguments| Box::pin(start_link_search(call, arguments)),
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

/// A Link search as the tools answer it.
fn link_search(search: &Value) -> Value {
    if search.is_null() {
        return Value::Null;
    }
    compact(json!({
        "state": search["state"],
        "stopped_by": search["stopped_by"],
        "started_by": search["started_by"],
        "started_at": search["started_at"],
        "finished_at": search["finished_at"],
        "source": search["source"],
        "releases": search["releases"],
        "artists": search["artists"],
        "total": search["total"],
        "searched": search["searched"],
        "strong": search["strong"],
        "good": search["good"],
        "weak": search["weak"],
        "found_nothing": search["nothing"],
        "did_not_answer": search["failed"],
        "estimated_seconds_left": search["estimated_seconds_left"],
        "error": search["error"],
    }))
}

async fn start_link_search(call: Call, given: Value) -> Result<Value, ToolError> {
    let asked: StartArguments = arguments(given)?;
    if asked.releases.is_none() && asked.artists.is_none() {
        return Err(ToolError::bad_request(
            "say which to search: releases, artists or both (each {} for every one)",
        ));
    }
    let body = compact(json!({
        "releases": selection(asked.releases),
        "artists": selection(asked.artists),
        "source": asked.source,
        "search_again": asked.search_again,
        "include_dismissed": asked.include_dismissed,
    }));
    let search = call.post("/api/link-search", &body).await?;
    Ok(json!({
        "search": link_search(&search),
        "url": call.url("/suggested-links"),
    }))
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct NoArguments {}

pub const GET_LINK_SEARCH: Tool = Tool {
    name: "get_link_search",
    title: "Get the Link search",
    description: "The latest Link search and how far it is (searched of total, what it found by \
        strength, found nothing, did not answer, about how long is left), and the one before it. \
        null before the first.",
    schema: schema::<NoArguments>,
    effect: Effect::Reads,
    admin: false,
    raw_api: false,
    routes: &[("get", "/api/link-search")],
    run: |call, arguments| Box::pin(get_link_search(call, arguments)),
};

async fn get_link_search(call: Call, given: Value) -> Result<Value, ToolError> {
    let _: NoArguments = arguments(given)?;
    let status = call.get("/api/link-search", &json!({})).await?;
    Ok(json!({
        "search": link_search(&status["search"]),
        "previous": link_search(&status["previous"]),
        "url": call.url("/suggested-links"),
    }))
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct ListArguments {
    /// Only those for Releases (release) or Artists (artist).
    #[serde(default)]
    kind: Option<String>,
    /// Only those looked for in musicbrainz or discogs.
    #[serde(default)]
    source: Option<String>,
    /// Only those whose best candidate is strong, good or weak.
    #[serde(default)]
    strength: Option<String>,
    /// true for the dismissed ones instead.
    #[serde(default)]
    dismissed: Option<bool>,
    /// true for only those with a candidate preselected, false for those
    /// that need choosing.
    #[serde(default)]
    preselected: Option<bool>,
    #[serde(flatten)]
    paging: Paging,
}

pub const LIST_SUGGESTED_LINKS: Tool = Tool {
    name: "list_suggested_links",
    title: "List Suggested links",
    description: "The Suggested links waiting for review, newest first: each a Release or Artist \
        missing one source, with the entries a Link search found for it there (candidates, best \
        first: title, credit, codes, counts, strength strong/good/weak and why, and the Release \
        or Artist already linked to it, if any, which means a duplicate and is never linked in \
        bulk), and the preselected one. strong_preselected counts what linking every strong one \
        would link.",
    schema: schema::<ListArguments>,
    effect: Effect::Reads,
    admin: false,
    raw_api: false,
    routes: &[("get", "/api/suggested-links")],
    run: |call, arguments| Box::pin(list_suggested_links(call, arguments)),
};

/// A Suggested link as the tools answer it, its candidates trimmed.
fn suggested_link(call: &Call, link: &Value) -> Value {
    let object = if link["kind"] == "artist" {
        artist_summary(call, &link["artist"])
    } else {
        release_summary(call, &link["release"])
    };
    let candidates: Vec<Value> = link["candidates"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| {
            let artist = &c["artist"];
            compact(json!({
                "external_id": c["external_id"],
                "title": c["title"],
                "credit": c["artist_credit"],
                "label": c["label"],
                "catalogue_number": c["catalogue_number"],
                "barcode": c["barcode"],
                "country": c["country"],
                "date": c["date"],
                "media": c["medium_count"],
                "tracks": c["track_count"],
                "strength": c["strength"],
                "why": c["why"],
                "aliases": artist["aliases"],
                "releases_on_source": artist["releases"],
                "releases_here": artist["releases_here"],
                "linked_to": c["linked_to"],
                "url": c["url"],
            }))
        })
        .collect();
    let mut shaped = compact(json!({
        "id": link["id"],
        "kind": link["kind"],
        "looking_in": link["source"],
        "revision": link["revision"],
        "candidates": candidates,
        "preselected": link["preselected"],
        "lookup_failed": link["lookup_failed"],
        "dismissed": link["dismissed"],
        "url": call.url(&format!("/suggested-links?link={}", link["id"])),
    }));
    let key = if link["kind"] == "artist" {
        "artist"
    } else {
        "release"
    };
    shaped[key] = object;
    shaped
}

async fn list_suggested_links(call: Call, given: Value) -> Result<Value, ToolError> {
    let asked: ListArguments = arguments(given)?;
    let paging = asked.paging;
    let page = call
        .get(
            "/api/suggested-links",
            &paging.add_to(compact(json!({
                "kind": asked.kind,
                "source": asked.source,
                "strength": asked.strength,
                "dismissed": asked.dismissed,
                "preselected": asked.preselected,
            }))),
        )
        .await?;
    let links: Vec<Value> = page["links"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|link| suggested_link(&call, link))
        .collect();
    let mut answer = paging.answer("suggested_links", links, &page["total"]);
    answer["strong_preselected"] = page["strong_preselected"].clone();
    Ok(answer)
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct LinkArguments {
    /// The Suggested link to link (from list_suggested_links). Leave it out
    /// with strong: true.
    #[serde(default)]
    id: Option<i64>,
    /// One of its candidates' external_id, or any other ID or link of the
    /// source's. Left out, its preselected candidate.
    #[serde(default)]
    external_id: Option<String>,
    /// The object's revision from list_suggested_links: linking fails if it
    /// changed since.
    #[serde(default)]
    revision: Option<i64>,
    /// true links every Suggested link whose preselected candidate is
    /// strong (only kind and source narrow it), each on its own, skipping
    /// any that can't be.
    #[serde(default)]
    strong: Option<bool>,
    /// With strong: only release or artist.
    #[serde(default)]
    kind: Option<String>,
    /// With strong: only those looked for in musicbrainz or discogs.
    #[serde(default)]
    source: Option<String>,
}

pub const LINK_SUGGESTED: Tool = Tool {
    name: "link_suggested",
    title: "Link Suggested links",
    description: "Link a Suggested link's Release or Artist to a candidate (its preselected one, \
        or the external_id given), or with strong: true every one whose preselected candidate is \
        strong. It sets the MusicBrainz or Discogs link and pulls nothing: every field stays as \
        it is (pull_release copies fields, when asked). Answers what was linked and skipped, and \
        change_set_id, which undo_change_set takes back. Link only when the User asks you to.",
    schema: schema::<LinkArguments>,
    effect: Effect::Changes {
        destructive: false,
        idempotent: false,
    },
    admin: false,
    raw_api: false,
    routes: &[
        ("post", "/api/suggested-links/{id}/link"),
        ("post", "/api/suggested-links/link-strong"),
    ],
    run: |call, arguments| Box::pin(link_suggested(call, arguments)),
};

/// What a link answered, as the tools answer it.
fn linked(call: &Call, done: &Value) -> Value {
    let page = |item: &Value| {
        let kind = if item["kind"] == "artist" {
            "artists"
        } else {
            "releases"
        };
        call.url(&format!("/{kind}/{}", item["object_id"]))
    };
    let linked: Vec<Value> = done["linked"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| {
            json!({
                "kind": item["kind"],
                "id": item["object_id"],
                "source": item["source"],
                "external_id": item["external_id"],
                "url": page(item),
            })
        })
        .collect();
    let skipped: Vec<Value> = done["skipped"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| {
            json!({
                "kind": item["kind"],
                "id": item["object_id"],
                "reason": item["reason"],
                "url": page(item),
            })
        })
        .collect();
    json!({"linked": linked, "skipped": skipped, "change_set_id": done["change_set_id"]})
}

async fn link_suggested(call: Call, given: Value) -> Result<Value, ToolError> {
    let asked: LinkArguments = arguments(given)?;
    if asked.strong.unwrap_or(false) {
        if asked.id.is_some() || asked.external_id.is_some() {
            return Err(ToolError::bad_request(
                "give id (and external_id) or strong: true, not both",
            ));
        }
        let done = call
            .post(
                "/api/suggested-links/link-strong",
                &compact(json!({"kind": asked.kind, "source": asked.source})),
            )
            .await?;
        return Ok(linked(&call, &done));
    }
    let id = asked
        .id
        .ok_or_else(|| ToolError::bad_request("give the Suggested link's id, or strong: true"))?;
    let body = json!({"external_id": asked.external_id});
    let if_match = asked.revision.map(|revision| format!("\"{revision}\""));
    let done = call
        .request(
            axum::http::Method::POST,
            &format!("/api/suggested-links/{id}/link"),
            None,
            Some(&body),
            if_match.as_deref(),
        )
        .await?
        .ok()?;
    Ok(linked(&call, &done))
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct DismissArguments {
    /// The Suggested link.
    id: i64,
    /// true (the default) dismisses it: no match on that source, and later
    /// searches skip it. false takes that back.
    #[serde(default)]
    dismissed: Option<bool>,
}

pub const DISMISS_SUGGESTED_LINK: Tool = Tool {
    name: "dismiss_suggested_link",
    title: "Dismiss a Suggested link",
    description: "Dismiss a Suggested link as having no match on its source (later Link searches \
        skip it unless told to include dismissed ones), or with dismissed: false put it back to \
        review with the candidates it had.",
    schema: schema::<DismissArguments>,
    effect: Effect::Changes {
        destructive: false,
        idempotent: true,
    },
    admin: false,
    raw_api: false,
    routes: &[("patch", "/api/suggested-links/{id}")],
    run: |call, arguments| Box::pin(dismiss_suggested_link(call, arguments)),
};

async fn dismiss_suggested_link(call: Call, given: Value) -> Result<Value, ToolError> {
    let asked: DismissArguments = arguments(given)?;
    let link = call
        .patch(
            &format!("/api/suggested-links/{}", asked.id),
            &json!({"dismissed": asked.dismissed.unwrap_or(true)}),
        )
        .await?;
    Ok(json!({"suggested_link": suggested_link(&call, &link)}))
}
