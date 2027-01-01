use crate::support;

use axum::{
    body::Body,
    http::{Request, StatusCode, header::CONTENT_TYPE},
};
use discurator_server::{AppState, openapi_json, openapi_schema_clashes, router};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use std::collections::BTreeMap;
use tower::ServiceExt;

/// The checked-in document, which the web app's client is generated from.
const CHECKED_IN: &str = include_str!("../openapi.json");

/// The web app's and native clients' generated code is built from the
/// checked-in document (ADR 0002), so it has to match the code. This is the
/// drift check CI relies on: there is no separate step for it.
#[test]
fn checked_in_spec_is_up_to_date() {
    let generated = openapi_json();
    if generated == CHECKED_IN {
        return;
    }
    // The documents are too long to print whole: show where they part.
    let (mut generated_lines, mut checked_in_lines) = (generated.lines(), CHECKED_IN.lines());
    let mut line = 1;
    let (generated_line, checked_in_line) = loop {
        match (generated_lines.next(), checked_in_lines.next()) {
            (Some(a), Some(b)) if a == b => line += 1,
            // Same lines, so they differ only in the final newline.
            (None, None) => break ("(end of file)", "(end of file)"),
            (a, b) => break (a.unwrap_or("(end of file)"), b.unwrap_or("(end of file)")),
        }
    };
    panic!(
        "crates/server/openapi.json is stale: it differs from what the code generates \
         from line {line}.\n  \
         generated:  {generated_line}\n  \
         checked in: {checked_in_line}\n\
         Regenerate and commit it:\n  \
         cargo run -p discurator-server -- openapi > crates/server/openapi.json"
    );
}

/// The operations of `spec` whose operationId isn't unique, or is missing,
/// as `"<id>: <method> <path>, …"`.
///
/// Ids are compared the way the web client's generator names functions,
/// ignoring case and underscores, so `get_release` and `getRelease` clash
/// too. It numbers clashing names by their place in the document
/// (`getRelease3`), so a new route could quietly renumber them.
fn operation_id_clashes(spec: &Value) -> Vec<String> {
    let mut by_id: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (path, item) in spec["paths"].as_object().unwrap() {
        for (method, operation) in item.as_object().unwrap() {
            if operation.get("responses").is_none() {
                continue; // `parameters`, `summary`: not an operation
            }
            let id = operation["operationId"].as_str().unwrap_or("(none)");
            let normalised = id.replace('_', "").to_lowercase();
            by_id
                .entry(normalised)
                .or_default()
                .push(format!("{id}: {method} {path}"));
        }
    }
    by_id
        .into_iter()
        .filter(|(id, operations)| operations.len() > 1 || id == "(none)")
        .map(|(_, mut operations)| {
            operations.sort();
            operations.join(", ")
        })
        .collect()
}

#[test]
fn operation_ids_are_unique() {
    let spec: Value = serde_json::from_str(&openapi_json()).unwrap();
    let clashes = operation_id_clashes(&spec);
    assert!(
        clashes.is_empty(),
        "every operation needs its own operationId (name the handler after its \
         area, e.g. get_musicbrainz_release):\n{}",
        clashes.join("\n")
    );
}

/// utoipa names a schema after its type and keeps only one of two that share
/// a name, so a client would type one of them wrongly (#201).
#[test]
fn schema_names_are_unique() {
    let clashes = openapi_schema_clashes();
    assert!(
        clashes.is_empty(),
        "two types publish the same schema name, and the document keeps only one; \
         rename one with #[schema(as = …)]:\n{}",
        clashes.join("\n")
    );
}

/// What `spec` refers to but doesn't have, each with the first place that
/// does: `"#/components/schemas/Order, from /paths/~1api~1jobs/get/…"`.
fn dangling_references(spec: &Value) -> Vec<String> {
    fn walk(spec: &Value, value: &Value, at: &str, dangling: &mut BTreeMap<String, String>) {
        match value {
            // A `$ref`, or an entry of a discriminator's `mapping`.
            Value::String(reference) => {
                if let Some(pointer) = reference.strip_prefix('#')
                    && pointer.starts_with("/components/")
                    && spec.pointer(pointer).is_none()
                {
                    dangling
                        .entry(reference.clone())
                        .or_insert_with(|| at.to_owned());
                }
            }
            Value::Array(items) => {
                for (index, item) in items.iter().enumerate() {
                    walk(spec, item, &format!("{at}/{index}"), dangling);
                }
            }
            Value::Object(fields) => {
                for (name, field) in fields {
                    let name = name.replace('~', "~0").replace('/', "~1");
                    walk(spec, field, &format!("{at}/{name}"), dangling);
                }
            }
            _ => {}
        }
    }
    let mut dangling = BTreeMap::new();
    walk(spec, spec, "", &mut dangling);
    dangling
        .into_iter()
        .map(|(reference, at)| format!("{reference}, from {at}"))
        .collect()
}

/// utoipa collects the schemas of bodies and responses by itself, but not a
/// query parameter's type: that has to be listed by hand (#1399). Without it
/// the web app's client loses the parameter's type, and a stricter generator
/// refuses the document.
#[test]
fn every_reference_is_defined() {
    let spec: Value = serde_json::from_str(&openapi_json()).unwrap();
    let dangling = dangling_references(&spec);
    assert!(
        dangling.is_empty(),
        "the document refers to schemas it doesn't have; add a query parameter's type to \
         `ApiDoc`'s `components(schemas(…))` in `openapi.rs`, or inline it with \
         #[param(inline)]:\n{}",
        dangling.join("\n")
    );
}

/// The `User` extractor takes a personal API token wherever it takes a
/// session, so every operation documented with the `session` scheme lists
/// `personal_token` beside it, except the few that take a `SessionUser` or an
/// `AdminSession`.
#[test]
fn routes_for_users_take_personal_tokens() {
    const SESSION_ONLY: [&str; 21] = [
        "create_personal_token",
        "allow_device_sign_in",
        "change_password",
        "create_user_group",
        "update_user_group",
        "delete_user_group",
        "add_user_group_member",
        "remove_user_group_member",
        "update_me",
        "connect_identity_provider",
        "disconnect_identity_provider",
        "set_up_two_factor",
        "confirm_two_factor",
        "turn_off_two_factor",
        "reset_two_factor",
        "list_managed_users",
        "add_user",
        "get_managed_user",
        "update_user",
        "delete_user",
        "reset_user_password",
    ];
    let spec: Value = serde_json::from_str(&openapi_json()).unwrap();
    let mut missing = Vec::new();
    for (path, item) in spec["paths"].as_object().unwrap() {
        for (method, operation) in item.as_object().unwrap() {
            let Some(security) = operation["security"].as_array() else {
                continue;
            };
            let schemes: Vec<&str> = security
                .iter()
                .flat_map(|requirement| requirement.as_object().unwrap().keys())
                .map(String::as_str)
                .collect();
            let id = operation["operationId"].as_str().unwrap_or_default();
            let session_only = SESSION_ONLY.contains(&id);
            if schemes.contains(&"session") && schemes.contains(&"personal_token") == session_only {
                missing.push(format!("{id}: {method} {path} has {schemes:?}"));
            }
        }
    }
    assert!(
        missing.is_empty(),
        "a route taking a `User` documents `security((\"session\" = []), \
         (\"personal_token\" = []))`, one taking a `SessionUser` only the session:\n{}",
        missing.join("\n")
    );
}

#[test]
fn a_reference_to_nothing_is_dangling() {
    let schema = |name: &str| json!({"$ref": format!("#/components/schemas/{name}")});
    let spec = json!({
        "paths": {"/a": {"get": {"parameters": [
            {"name": "order", "schema": schema("Order")},
            {"name": "sort", "schema": {"type": "array", "items": schema("Missing")}},
        ]}}},
        "components": {"schemas": {"Order": {"type": "string"}}},
    });
    assert_eq!(
        dangling_references(&spec),
        ["#/components/schemas/Missing, from /paths/~1a/get/parameters/1/schema/items/$ref"]
    );
}

#[test]
fn a_duplicate_operation_id_is_a_clash() {
    let ok = |id: &str| json!({"operationId": id, "responses": {}});
    let spec = json!({"paths": {
        "/api/releases/{id}": {"get": ok("get_release"), "put": ok("replace_release")},
        "/api/musicbrainz/releases/{id}": {"get": ok("get_release")},
        "/api/discogs/releases/{id}": {"get": ok("getRelease")},
        "/api/other": {"get": {"responses": {}}, "parameters": []},
    }});
    assert_eq!(
        operation_id_clashes(&spec),
        [
            "(none): get /api/other",
            "getRelease: get /api/discogs/releases/{id}, \
             get_release: get /api/musicbrainz/releases/{id}, \
             get_release: get /api/releases/{id}",
        ]
    );
}

/// Against the generated document, not the checked-in one: a stale file is
/// `checked_in_spec_is_up_to_date`'s to report, in a few lines rather than
/// the two documents in full.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn served_spec_is_the_generated_one(pool: PgPool) {
    let response = router(AppState {
        db: pool,
        auth: Default::default(),
        events: Default::default(),
        connections: Default::default(),
        drive_offsets: Default::default(),
        musicbrainz: support::no_musicbrainz(),
        discogs: support::no_discogs(),
        secret_key: None,
        images: Default::default(),
        transfer_spool: Default::default(),
        cover_art_archive: support::no_cover_art_archive(),
        apple_music: support::no_apple_music(),
        following: Default::default(),
    })
    .oneshot(Request::get("/openapi.json").body(Body::empty()).unwrap())
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[CONTENT_TYPE], "application/json");
    let body = response.into_body().collect().await.unwrap().to_bytes();
    assert!(
        std::str::from_utf8(&body).unwrap() == openapi_json(),
        "/openapi.json serves something other than openapi_json()"
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn error_bodies_match_the_documented_schema(pool: PgPool) {
    let response = router(AppState {
        db: pool,
        auth: Default::default(),
        events: Default::default(),
        connections: Default::default(),
        drive_offsets: Default::default(),
        musicbrainz: support::no_musicbrainz(),
        discogs: support::no_discogs(),
        secret_key: None,
        images: Default::default(),
        transfer_spool: Default::default(),
        cover_art_archive: support::no_cover_art_archive(),
        apple_music: support::no_apple_music(),
        following: Default::default(),
    })
    .oneshot(Request::get("/no/such/thing").body(Body::empty()).unwrap())
    .await
    .unwrap();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let body: Value = serde_json::from_slice(&body).unwrap();

    let spec: Value = serde_json::from_str(CHECKED_IN).unwrap();
    let schemas = &spec["components"]["schemas"];
    // Every field it has is documented, and it has every required one; the
    // optional ones (`held_by`) are only on some errors.
    let properties = schemas["ApiError"]["properties"].as_object().unwrap();
    let mut required: Vec<&str> = schemas["ApiError"]["required"]
        .as_array()
        .unwrap()
        .iter()
        .map(|name| name.as_str().unwrap())
        .collect();
    let mut actual: Vec<&str> = body
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    required.sort_unstable();
    actual.sort_unstable();
    assert_eq!(actual, required);
    assert!(properties.contains_key("held_by"));

    let codes = schemas["ErrorCode"]["enum"].as_array().unwrap();
    assert!(
        codes.contains(&body["code"]),
        "{} is not documented",
        body["code"]
    );
}

/// Each Capability's feature is in the document, and `GET /api/version`'s
/// schema lists every Capability, in order, for clients (ADR 0016).
#[test]
fn capabilities_match_the_features_present() {
    let spec: Value = serde_json::from_str(&openapi_json()).unwrap();
    let problems = discurator_server::capabilities::problems(&spec);
    assert!(
        problems.is_empty(),
        "a Capability names what in the document shows its feature \
         (`crate::capabilities`):\n{}",
        problems.join("\n")
    );
    let description = spec["components"]["schemas"]["ServerVersion"]["properties"]["capabilities"]
        ["description"]
        .as_str()
        .unwrap();
    let listed: Vec<&str> = description
        .lines()
        .filter_map(|line| line.strip_prefix("- `"))
        .filter_map(|line| line.split('`').next())
        .collect();
    assert_eq!(
        listed,
        discurator_server::capabilities::names(),
        "`ServerVersion::capabilities`' doc comment lists every Capability, in order"
    );
}

#[test]
fn a_capability_without_its_feature_is_a_problem() {
    let problems = discurator_server::capabilities::problems(&json!({"paths": {}}));
    assert!(
        problems.contains(&"suggested_links: no operation `list_suggested_links`".to_owned()),
        "{problems:#?}"
    );
    assert!(
        problems.contains(&"missing_discs: no property `Disc.missing`".to_owned()),
        "{problems:#?}"
    );
    assert!(
        problems.contains(&"digital_copies: `CopyKind` has no value `digital`".to_owned()),
        "{problems:#?}"
    );
}
