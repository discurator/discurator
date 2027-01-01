//! The edit history's tools (#540): reading it, so an agent can check its
//! own work, and undoing a Change set, which previews first.

use serde::Deserialize;
use serde_json::{Value, json};

use super::{Effect, Tool, schema, shape::Paging};
use crate::{
    history::Kind,
    mcp::{Call, ToolError, arguments},
};

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct HistoryArguments {
    /// One object's history: release, artist, copy, collection, location
    /// or media_library, with `id`.
    #[serde(default)]
    object: Option<String>,
    /// The object's id, with `object`.
    #[serde(default)]
    id: Option<i64>,
    /// One Change set, by its id, with all its Changes (paged).
    #[serde(default)]
    change_set_id: Option<i64>,
    /// Only what this token made: the Change sets of your own work.
    #[serde(default)]
    mine: Option<bool>,
    /// Only those made by this User.
    #[serde(default)]
    user_id: Option<i64>,
    /// Only those made this way: web, token, mcp or system.
    #[serde(default)]
    via: Option<String>,
    /// Only those that changed this kind of object.
    #[serde(default)]
    object_kind: Option<String>,
    /// Only those made at or after this time (RFC 3339).
    #[serde(default)]
    since: Option<String>,
    /// Only those made before this time (RFC 3339).
    #[serde(default)]
    until: Option<String>,
    #[serde(flatten)]
    paging: Paging,
}

pub const GET_HISTORY: Tool = Tool {
    name: "get_history",
    title: "Read the edit history",
    description: "What was changed, by whom and how, newest first: Change sets (everything one \
        request, tool call or system run changed), each with its Changes (a Release, Artist, \
        Copy, Collection, Location or Media library, and the fields that changed, old and new). \
        Give object and id for one object's history, change_set_id for one Change set, or \
        neither for the feed, filtered (mine: true for what this token did, to check your own \
        work). Each Change set's id is what undo_change_set takes.",
    schema: schema::<HistoryArguments>,
    effect: Effect::Reads,
    admin: false,
    raw_api: false,
    routes: &[
        ("get", "/api/change-sets"),
        ("get", "/api/change-sets/{id}"),
        ("get", "/api/history/{object}/{id}"),
    ],
    run: |call, arguments| Box::pin(get_history(call, arguments)),
};

/// `name` as an object kind, or `bad_request`.
fn kind(name: &str) -> Result<Kind, ToolError> {
    serde_json::from_value(json!(name)).map_err(|_| {
        ToolError::bad_request(format!(
            "{name} isn't a kind of object: release, artist, copy, collection, location or \
             media_library"
        ))
    })
}

/// A Change set as the tools answer it: who, how, and its Changes, each
/// object with its `url`.
fn change_set(call: &Call, set: &Value) -> Value {
    let changes: Vec<Value> = set["changes"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|change| {
            let object = change["object"].as_str().unwrap_or_default();
            let page = kind(object).map_or_else(
                |_| String::new(),
                |kind| kind.page(change["object_id"].as_i64().unwrap_or_default()),
            );
            let fields: serde_json::Map<String, Value> = change["fields"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|field| {
                    let mut change = json!({"old": field["old"], "new": field["new"]});
                    if !field["name"].is_null() {
                        change["name"] = field["name"].clone();
                    }
                    (
                        field["field"].as_str().unwrap_or_default().to_owned(),
                        change,
                    )
                })
                .collect();
            json!({
                "object": object,
                "id": change["object_id"],
                "label": change["label"],
                "action": change["action"],
                "revision": change["revision"],
                "fields": fields,
                "url": call.url(&page),
            })
        })
        .collect();
    let mut shaped = json!({
        "id": set["id"],
        "made_at": set["made_at"],
        "by": set["user"]["name"],
        "via": set["via"],
        "change_count": set["change_count"],
        "changes": changes,
    });
    for field in ["tool", "run", "undoes"] {
        if !set[field].is_null() {
            shaped[field] = set[field].clone();
        }
    }
    if !set["token"].is_null() {
        shaped["token"] = set["token"]["name"].clone();
    }
    if set["undone_by"].as_array().is_some_and(|by| !by.is_empty()) {
        shaped["undone_by"] = set["undone_by"].clone();
    }
    shaped
}

async fn get_history(call: Call, given: Value) -> Result<Value, ToolError> {
    let asked: HistoryArguments = arguments(given)?;
    let paging = asked.paging;
    if let Some(id) = asked.change_set_id {
        let set = call
            .get(&format!("/api/change-sets/{id}"), &paging.add_to(json!({})))
            .await?;
        let mut shaped = change_set(&call, &set);
        let changes = shaped["changes"]
            .take()
            .as_array()
            .cloned()
            .unwrap_or_default();
        let page = paging.answer("changes", changes, &set["change_count"]);
        shaped["changes"] = page["changes"].clone();
        shaped["next"] = page["next"].clone();
        return Ok(json!({"change_set": shaped}));
    }
    if let Some(object) = &asked.object {
        let object = kind(object)?;
        let id = asked
            .id
            .ok_or_else(|| ToolError::bad_request("give the object's id too"))?;
        let history = call
            .get(
                &format!(
                    "/api/history/{}/{id}",
                    json!(object).as_str().unwrap_or_default()
                ),
                &paging.add_to(json!({})),
            )
            .await?;
        let sets: Vec<Value> = history["change_sets"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|set| change_set(&call, set))
            .collect();
        let mut answer = paging.answer("change_sets", sets, &history["total"]);
        answer["object"] = json!(object);
        answer["id"] = json!(id);
        answer["url"] = json!(call.url(&object.page(id)));
        answer["history_starts_here"] = history["history_starts_here"].clone();
        return Ok(answer);
    }
    if let Some(object) = &asked.object_kind {
        kind(object)?;
    }
    let token_id = asked
        .mine
        .unwrap_or(false)
        .then(|| call.caller().delegated.token.id);
    let query = paging.add_to(json!({
        "user_id": asked.user_id,
        "via": asked.via,
        "token_id": token_id,
        "object": asked.object_kind,
        "since": asked.since,
        "until": asked.until,
    }));
    let page = call.get("/api/change-sets", &query).await?;
    let sets: Vec<Value> = page["change_sets"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|set| change_set(&call, set))
        .collect();
    Ok(paging.answer("change_sets", sets, &page["total"]))
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct UndoArguments {
    /// The Change set to undo (from get_history).
    change_set_id: i64,
    /// Left out or false, only the preview: what it would put back, and
    /// what it leaves out. true undoes it.
    #[serde(default)]
    confirm: Option<bool>,
}

pub const UNDO_CHANGE_SET: Tool = Tool {
    name: "undo_change_set",
    title: "Undo a Change set",
    description: "Undo a Change set: put back what its Changes changed, as a new edit (which can \
        itself be undone). First call it without confirm for the preview: each field it would \
        put back, and what it leaves out and why (a field changed since, an object deleted \
        since, a removed Photo, a Discogs link). An object the Change set made is deleted, if \
        nothing has changed it since. An object it deleted is made again with its id and final \
        state (action restore), with everything else it deleted; it is refused, saying why, when \
        one can't be (a name taken since, what it was in deleted since). A Merge is undone the \
        same way: the merged Artist back with its id, names and links, and the credits it \
        moved naming it again, but those edited since. Then call it again with confirm: true \
        to undo it.",
    schema: schema::<UndoArguments>,
    effect: Effect::Changes {
        destructive: false,
        idempotent: false,
    },
    admin: false,
    raw_api: false,
    routes: &[
        ("get", "/api/change-sets/{id}/undo"),
        ("post", "/api/change-sets/{id}/undo"),
    ],
    run: |call, arguments| Box::pin(undo_change_set(call, arguments)),
};

/// What undoing does to each object, as the tools answer it.
fn undo_objects(call: &Call, objects: &Value) -> Value {
    Value::Array(
        objects
            .as_array()
            .into_iter()
            .flatten()
            .map(|object| {
                let page = object["object"]
                    .as_str()
                    .and_then(|name| kind(name).ok())
                    .map_or_else(String::new, |kind| {
                        kind.page(object["id"].as_i64().unwrap_or_default())
                    });
                let fields: serde_json::Map<String, Value> = object["fields"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|field| {
                        let mut change = json!({"now": field["old"], "becomes": field["new"]});
                        if !field["name"].is_null() {
                            change["name"] = field["name"].clone();
                        }
                        (
                            field["field"].as_str().unwrap_or_default().to_owned(),
                            change,
                        )
                    })
                    .collect();
                json!({
                    "object": object["object"],
                    "id": object["id"],
                    "label": object["label"],
                    "action": object["action"],
                    "fields": fields,
                    "left_out": object["left_out"],
                    "url": call.url(&page),
                })
            })
            .collect(),
    )
}

async fn undo_change_set(call: Call, given: Value) -> Result<Value, ToolError> {
    let asked: UndoArguments = arguments(given)?;
    let path = format!("/api/change-sets/{}/undo", asked.change_set_id);
    let preview = call.read(&path).await?;
    if !asked.confirm.unwrap_or(false) {
        return Ok(json!({
            "change_set_id": asked.change_set_id,
            "undone": false,
            "possible": preview["possible"],
            "refused": preview["refused"],
            "objects": undo_objects(&call, &preview["objects"]),
            "next": if preview["possible"] == json!(true) {
                "call undo_change_set again with confirm: true to undo it"
            } else {
                "it can't be undone"
            },
        }));
    }
    let undone = call.post(&path, &json!({})).await?;
    Ok(json!({
        "change_set_id": asked.change_set_id,
        "undone": true,
        "undone_by": undone["change_set_id"],
        "objects": undo_objects(&call, &undone["objects"]),
    }))
}
