//! Every route answers a malformed request with the same JSON `{code,
//! message}` body as any other error, never axum's plain-text rejections:
//! each operation in the OpenAPI document, and the debug-only dev routes, is
//! sent a body and a query string that no handler takes. A method a path
//! doesn't take gets one too, rather than axum's empty 405.

use crate::support;

use std::sync::Arc;

use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode, header},
};
use discurator_server::{
    auth::{self, Auth, Identity, session},
    discogs::{self, Discogs},
    images::cover_art_archive::{self, CoverArtArchive},
    musicbrainz::{self, MusicBrainz},
    openapi_json, router,
};
use http_body_util::BodyExt;
use serde_json::Value;
use sqlx::PgPool;
use tower::ServiceExt;

/// Nothing listens here, so a request that got past its extractors to a
/// provider fails fast instead of reaching the real one.
const NOWHERE: &str = "http://127.0.0.1:9";

/// Bodies no route takes: `(Content-Type, body)`.
const BAD_BODIES: [(Option<&str>, &str); 6] = [
    (Some("application/json"), "{"),
    (Some("application/json"), "[1, 2, 3]"),
    (Some("text/plain"), "{}"),
    (None, "{}"),
    (Some("multipart/form-data"), "{}"),
    (
        Some("multipart/form-data; boundary=discurator"),
        "not a multipart body",
    ),
];

async fn app(pool: &PgPool) -> (Router, String) {
    let mut state = support::state(pool.clone());
    state.auth = Arc::new(Auth {
        dev_sign_in: true,
        ..Auth::default()
    });
    state.musicbrainz = MusicBrainz::new(musicbrainz::Settings::new(NOWHERE, None));
    state.discogs = Discogs::new(discogs::Settings::new(NOWHERE, None));
    state.cover_art_archive =
        CoverArtArchive::new(cover_art_archive::Settings::new(NOWHERE, "Discurator/test"));
    let user = auth::sign_in(
        pool,
        &Identity {
            issuer: "https://idp.example.test".to_owned(),
            subject: "kim".to_owned(),
            name: "Kim".to_owned(),
            email: None,
        },
    )
    .await
    .unwrap();
    // Administrator, so the Administrator-only routes are reached too.
    discurator_server::users::set_admin(pool, user.id, true)
        .await
        .unwrap();
    let token = session::create(pool, user.id, support::SESSION_LIFETIME)
        .await
        .unwrap();
    (router(state), format!("{}={token}", session::COOKIE))
}

/// A value for a path parameter that parses, so the request gets as far as
/// its body and query.
fn path_value(spec: &Value, schema: &Value) -> String {
    if let Some(reference) = schema["$ref"].as_str() {
        let name = reference.trim_start_matches("#/components/schemas/");
        let target = &spec["components"]["schemas"][name];
        return path_value(spec, target);
    }
    if let Some(first) = schema["enum"].get(0) {
        return first.as_str().unwrap().to_owned();
    }
    match (schema["type"].as_str(), schema["format"].as_str()) {
        (Some("integer"), _) => "1".to_owned(),
        (_, Some("uuid")) => "00000000-0000-0000-0000-000000000000".to_owned(),
        _ => "x".to_owned(),
    }
}

/// One route, and what it reads.
struct Operation {
    method: Method,
    path: String,
    query: Vec<String>,
    has_body: bool,
}

fn operations(spec: &Value) -> Vec<Operation> {
    let mut operations = Vec::new();
    for (template, item) in spec["paths"].as_object().unwrap() {
        for (method, operation) in item.as_object().unwrap() {
            let Ok(method) = method.to_uppercase().parse::<Method>() else {
                continue;
            };
            let parameters = operation["parameters"].as_array().cloned();
            let mut path = template.clone();
            let mut query = Vec::new();
            for parameter in parameters.unwrap_or_default() {
                let name = parameter["name"].as_str().unwrap().to_owned();
                match parameter["in"].as_str().unwrap() {
                    "path" => {
                        let value = path_value(spec, &parameter["schema"]);
                        path = path.replace(&format!("{{{name}}}"), &value);
                    }
                    "query" => query.push(name),
                    _ => {}
                }
            }
            operations.push(Operation {
                method,
                path,
                query,
                has_body: operation.get("requestBody").is_some(),
            });
        }
    }
    operations
}

/// Send the request, which must be refused with a JSON `{code, message}`;
/// what was wrong with the answer if it wasn't.
async fn refusal_problem(
    app: &Router,
    cookie: &str,
    method: &Method,
    uri: &str,
    body: Option<(Option<&str>, &str)>,
) -> Option<String> {
    let sent = format!("{body:?}");
    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::COOKIE, cookie);
    let body = match body {
        Some((content_type, body)) => {
            if let Some(content_type) = content_type {
                request = request.header(header::CONTENT_TYPE, content_type);
            }
            Body::from(body.to_owned())
        }
        None => Body::empty(),
    };
    let response = app
        .clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .map(|value| value.to_str().unwrap().to_owned());
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let json = serde_json::from_slice::<Value>(&bytes).ok();
    let fine = status.is_client_error()
        && content_type.as_deref() == Some("application/json")
        && json.is_some_and(|json| json["code"].is_string() && json["message"].is_string());
    (!fine).then(|| {
        format!(
            "{method} {uri} with {sent}: {status}, {content_type:?}, {}",
            String::from_utf8_lossy(&bytes)
        )
    })
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn every_route_refuses_a_malformed_request_with_json(pool: PgPool) {
    let (app, cookie) = app(&pool).await;
    let spec: Value = serde_json::from_str(&openapi_json()).unwrap();
    let mut operations = operations(&spec);
    // Not in the document, which is the same in every build.
    if cfg!(debug_assertions) {
        for path in [
            "/api/auth/dev-login",
            "/api/events/dev-ping",
            "/api/agents/1/dev-command",
        ] {
            operations.push(Operation {
                method: Method::POST,
                path: path.to_owned(),
                query: Vec::new(),
                has_body: true,
            });
        }
    }

    let mut checked = 0;
    let mut problems = Vec::new();
    for operation in &operations {
        if operation.has_body {
            for body in BAD_BODIES {
                problems.extend(
                    refusal_problem(
                        &app,
                        &cookie,
                        &operation.method,
                        &operation.path,
                        Some(body),
                    )
                    .await,
                );
                checked += 1;
            }
        }
        if !operation.query.is_empty() {
            // Every parameter twice: none of the routes takes a list for
            // all of them, and a repeated single value is an error.
            let query: Vec<String> = operation
                .query
                .iter()
                .flat_map(|name| [format!("{name}=x"), format!("{name}=y")])
                .collect();
            let uri = format!("{}?{}", operation.path, query.join("&"));
            problems.extend(refusal_problem(&app, &cookie, &operation.method, &uri, None).await);
            checked += 1;
        }
    }
    assert!(checked > 100, "only {checked} requests were checked");
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn every_path_refuses_a_method_it_does_not_take_with_json(pool: PgPool) {
    let (app, cookie) = app(&pool).await;
    let spec: Value = serde_json::from_str(&openapi_json()).unwrap();
    let mut paths: Vec<(String, Vec<Method>)> = Vec::new();
    for operation in operations(&spec) {
        match paths.iter_mut().find(|(path, _)| *path == operation.path) {
            Some((_, methods)) => methods.push(operation.method),
            None => paths.push((operation.path, vec![operation.method])),
        }
    }
    // Served beside the API, outside the document.
    paths.push(("/openapi.json".to_owned(), vec![Method::GET]));

    let mut checked = 0;
    let mut problems = Vec::new();
    for (path, taken) in &paths {
        let untaken = [
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
        ]
        .into_iter()
        .filter(|method| !taken.contains(method));
        for method in untaken {
            let request = Request::builder()
                .method(&method)
                .uri(path)
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            let status = response.status();
            let allow = response.headers().get(header::ALLOW).cloned();
            let bytes = response.into_body().collect().await.unwrap().to_bytes();
            let json = serde_json::from_slice::<Value>(&bytes).unwrap_or_default();
            checked += 1;
            if status != StatusCode::METHOD_NOT_ALLOWED
                || json["code"] != "method_not_allowed"
                || !json["message"].is_string()
                || allow.is_none()
            {
                problems.push(format!(
                    "{method} {path}: {status}, Allow {allow:?}, {}",
                    String::from_utf8_lossy(&bytes)
                ));
            }
        }
    }
    assert!(checked > 50, "only {checked} requests were checked");
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
