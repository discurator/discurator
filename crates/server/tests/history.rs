//! The edit history (#540): every route that changes a Release, Artist,
//! Copy, Collection, Location or Media library records its Changes in a
//! Change set; reading them under the objects' own visibility; and undoing
//! a Change set.
//!
//! Every test of every route is held to the history besides: in debug
//! builds `history::check` panics at a request that changed one of these
//! objects without recording it (`docs/agents/rewrite/history.md`).

use crate::support;

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use discurator_server::{
    agents,
    auth::{self, Auth, Identity, User, session},
    openapi_json,
    personal_tokens::{self, Scopes},
    users,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{
    Browser, Response,
    mcp::{MCP, Server},
};

/// The routes that change a Release, Artist, Copy, Collection, Location or
/// Media library, and so record Changes.
const RECORDING: [&str; 52] = [
    "POST /api/artists",
    "POST /api/artists/delete",
    "PUT /api/artists/{id}",
    "DELETE /api/artists/{id}",
    "POST /api/artists/{id}/merge",
    "POST /api/artists/{id}/variants",
    "POST /api/change-sets/{id}/undo",
    "POST /api/collections",
    "PUT /api/collections/{id}",
    "DELETE /api/collections/{id}",
    "PUT /api/collections/{id}/discogs",
    "DELETE /api/collections/{id}/discogs",
    "POST /api/collections/{id}/discogs/conflicts/resolve",
    "POST /api/collections/{id}/discogs/folder-mappings/apply",
    "POST /api/collections/{id}/discogs/import",
    "PUT /api/collections/{id}/discogs/import-filter",
    "POST /api/collections/{id}/discogs/pull",
    "POST /api/collections/{id}/discogs/refresh",
    "PUT /api/collections/{id}/sharing",
    "POST /api/collections/{id}/suggested-copies/accept",
    "POST /api/copies",
    "POST /api/copies/add",
    "POST /api/copies/delete",
    "PUT /api/copies/{id}",
    "DELETE /api/copies/{id}",
    "POST /api/copies/{id}/photos",
    "PATCH /api/copies/{id}/photos/{photo_id}",
    "DELETE /api/copies/{id}/photos/{photo_id}",
    "POST /api/found-albums/{id}/confirm",
    "POST /api/locations",
    "PUT /api/locations/{id}",
    "DELETE /api/locations/{id}",
    "POST /api/media-libraries",
    "PUT /api/media-libraries/{id}",
    "DELETE /api/media-libraries/{id}",
    // A library made to follow is deleted with it.
    "DELETE /api/media-libraries/{id}/follow-dry-run",
    "POST /api/media-libraries/{id}/stop-following",
    "POST /api/media-libraries/{id}/forget",
    "POST /api/media-libraries/{id}/found-albums/confirm",
    "POST /api/releases",
    "POST /api/releases/delete",
    "POST /api/releases/import",
    "PUT /api/releases/{id}",
    "DELETE /api/releases/{id}",
    "POST /api/releases/{id}/pull/{source}",
    "POST /api/releases/{id}/pull",
    "POST /api/artists/{id}/pull",
    "POST /api/suggested-links/link-strong",
    "POST /api/suggested-links/{id}/link",
    "POST /api/suggested-merges/merge",
    "DELETE /api/user-groups/{id}",
    "DELETE /api/users/{id}",
];

/// Of [`RECORDING`], those this file doesn't drive, because they need an
/// Agent, a source or a stored image, and the tests that drive them (under
/// `history::check`, which holds them to recording).
const DRIVEN_ELSEWHERE: [(&str, &str); 23] = [
    ("DELETE /api/users/{id}", "tests/managed_users.rs"),
    (
        "PUT /api/collections/{id}/discogs",
        "tests/discogs_oauth.rs",
    ),
    ("DELETE /api/collections/{id}/discogs", "tests/discogs.rs"),
    (
        "POST /api/collections/{id}/discogs/conflicts/resolve",
        "tests/discogs_pull.rs",
    ),
    (
        "POST /api/collections/{id}/discogs/folder-mappings/apply",
        "tests/discogs_folders.rs",
    ),
    (
        "POST /api/collections/{id}/discogs/import",
        "tests/discogs_import.rs",
    ),
    (
        "PUT /api/collections/{id}/discogs/import-filter",
        "tests/discogs_import_filter.rs",
    ),
    (
        "POST /api/collections/{id}/discogs/pull",
        "tests/discogs_pull.rs",
    ),
    (
        "POST /api/collections/{id}/discogs/refresh",
        "tests/discogs_accounts.rs",
    ),
    (
        "POST /api/collections/{id}/suggested-copies/accept",
        "tests/discogs_import.rs",
    ),
    ("POST /api/copies/{id}/photos", "tests/copy_photos.rs"),
    (
        "PATCH /api/copies/{id}/photos/{photo_id}",
        "tests/copy_photos.rs",
    ),
    (
        "DELETE /api/copies/{id}/photos/{photo_id}",
        "tests/copy_photos.rs",
    ),
    ("POST /api/found-albums/{id}/confirm", "tests/scans.rs"),
    ("POST /api/media-libraries", "tests/media_libraries.rs"),
    ("PUT /api/media-libraries/{id}", "tests/media_libraries.rs"),
    (
        "DELETE /api/media-libraries/{id}",
        "tests/media_libraries.rs",
    ),
    (
        "DELETE /api/media-libraries/{id}/follow-dry-run",
        "tests/follow_dry_runs.rs",
    ),
    (
        "POST /api/media-libraries/{id}/stop-following",
        "tests/taking_over.rs",
    ),
    (
        "POST /api/media-libraries/{id}/forget",
        "tests/taking_over.rs",
    ),
    (
        "POST /api/media-libraries/{id}/found-albums/confirm",
        "tests/scans.rs",
    ),
    ("POST /api/releases/import", "tests/musicbrainz.rs"),
    // It changes the Collections it has a grant on.
    ("DELETE /api/user-groups/{id}", "tests/user_groups.rs"),
];

/// Of [`RECORDING`], those driven elsewhere for the sources they need,
/// besides [`DRIVEN_ELSEWHERE`].
const NEED_A_SOURCE: [(&str, &str); 6] = [
    (
        "POST /api/releases/{id}/pull/{source}",
        "tests/musicbrainz.rs",
    ),
    ("POST /api/releases/{id}/pull", "tests/combined_pull.rs"),
    ("POST /api/artists/{id}/pull", "tests/musicbrainz.rs"),
    (
        "POST /api/suggested-links/link-strong",
        "tests/suggested_links.rs",
    ),
    (
        "POST /api/suggested-links/{id}/link",
        "tests/suggested_links.rs",
    ),
    (
        "POST /api/suggested-merges/merge",
        "tests/suggested_merges.rs",
    ),
];

/// Every other route that isn't a `GET`: none of them changes these
/// objects.
const NOT_RECORDING: [&str; 102] = [
    "PUT /api/agent/transfer-files/{id}/content",
    "POST /api/agents",
    "DELETE /api/agents/{id}",
    "PATCH /api/agents/{id}",
    "POST /api/agents/{id}/token",
    "POST /api/artist-credits/preview",
    "POST /api/auth/device/allow",
    "POST /api/auth/device/token",
    "POST /api/auth/logout",
    "POST /api/auth/password",
    "POST /api/auth/setup",
    "POST /api/bulk-jobs/{id}/cancel",
    "POST /api/bulk-jobs/{id}/execute",
    // The condition mapping and the folder mappings are the account's
    // settings; applying the folder mappings changes Copies.
    "PUT /api/collections/{id}/discogs/condition-mapping",
    "PUT /api/collections/{id}/discogs/folder-mappings",
    "DELETE /api/collections/{id}/discogs/folder-mappings/dropped",
    "PATCH /api/collections/{id}/suggested-copies",
    // Pushes change Discogs; one that files a Copy in a folder is a system
    // run of its own.
    "POST /api/copies/{id}/discogs-push",
    "POST /api/discogs-pushes/{id}/retry",
    // The order of a Copy's Photos isn't kept.
    "PUT /api/copies/{id}/photos/order",
    "POST /api/drive-offsets/fetch",
    "PATCH /api/drives/{id}",
    "POST /api/drives/{id}/detect",
    "POST /api/drives/{id}/eject",
    "POST /api/drives/{id}/load",
    "PUT /api/found-albums/{id}/choice",
    "POST /api/found-albums/{id}/ignore",
    "POST /api/found-albums/{id}/match",
    "POST /api/found-albums/{id}/unignore",
    "DELETE /api/holdings/{id}",
    "POST /api/holdings/{id}/check-rips",
    "POST /api/holdings/{id}/fix-tags",
    "POST /api/holdings/{id}/rename",
    "POST /api/holdings/{id}/replay-gain",
    "POST /api/holdings/{id}/verify",
    "POST /api/jobs",
    "POST /api/jobs/{id}/cancel",
    "POST /api/jobs/{id}/execute",
    "POST /api/jobs/{id}/retry",
    "DELETE /api/me/discogs",
    "POST /api/me/discogs/connect",
    "PUT /api/me/password",
    "PATCH /api/me/preferences",
    "POST /api/me/tokens",
    "DELETE /api/me/tokens/{id}",
    "POST /api/media-libraries/preview",
    "POST /api/media-libraries/{id}/bulk-jobs",
    "POST /api/media-libraries/{id}/resume",
    "POST /api/media-libraries/{id}/try-again",
    // Confirming starts nothing by itself: once the folder was looked at
    // again, the library's change is recorded as the Administrator's
    // (tests/follow_dry_runs.rs).
    "POST /api/media-libraries/{id}/follow-dry-run",
    "POST /api/media-libraries/{id}/follow-dry-run/confirm",
    "POST /api/media-libraries/{id}/restores",
    "POST /api/media-libraries/{id}/found-albums/choose",
    "POST /api/media-libraries/{id}/found-albums/match",
    "POST /api/media-libraries/{id}/scans",
    "POST /api/media-libraries/{id}/trash/empty",
    // Release images aren't kept in the history.
    "POST /api/releases/{id}/image-sources/{source}",
    "POST /api/releases/{id}/images",
    "PUT /api/releases/{id}/images/order",
    "DELETE /api/releases/{id}/images/{image_id}",
    "PATCH /api/releases/{id}/images/{image_id}",
    "POST /api/releases/{id}/snapshots",
    "DELETE /api/releases/{id}/snapshots/{snapshot_id}",
    "POST /api/artists/{id}/snapshots",
    "DELETE /api/artists/{id}/snapshots/{snapshot_id}",
    "POST /api/rip-sessions/{id}/cancel",
    // Starting a Rip may link its Release to MusicBrainz: a system run
    // (`rip`) of the request, held to the history by `history::check` in
    // tests/rips.rs.
    "POST /api/rip-sessions/{id}/start",
    "DELETE /api/rips/{id}",
    "POST /api/rips/{id}/discard",
    "POST /api/rips/{id}/finish",
    "PUT /api/settings",
    // A Fill-in pull's run records its Pulls in the background, after the
    // request, in one Change set (`fill_in`) carried on from it, which
    // tests/fill_in_pull.rs reads and undoes; the requests change nothing.
    "POST /api/fill-in-pull",
    "POST /api/fill-in-pull/cancel",
    "POST /api/fill-in-pull/preview",
    "POST /api/fill-in-pull/resume",
    // A Link search stores Suggested links and snapshots; linking them
    // records.
    "POST /api/link-search",
    "POST /api/link-search/cancel",
    "POST /api/link-search/preview",
    "POST /api/link-search/resume",
    "PATCH /api/suggested-links/{id}",
    "POST /api/suggested-links/{id}/candidate",
    "POST /api/suggested-links/{id}/search",
    "POST /api/suggested-merges/search",
    "POST /api/suggested-merges/{id}/dismiss",
    "POST /api/suggested-merges/{id}/undismiss",
    "POST /api/texts/preview",
    "POST /api/transfers/{id}/cancel",
    "POST /api/transfers/{id}/retry",
    // User groups aren't in the history: only their grants are, as a
    // Collection's.
    "POST /api/user-groups",
    "PATCH /api/user-groups/{id}",
    "PUT /api/user-groups/{id}/members/{user_id}",
    "DELETE /api/user-groups/{id}/members/{user_id}",
    "PATCH /api/me",
    "POST /api/me/identity-provider",
    "DELETE /api/me/identity-provider",
    "POST /api/me/two-factor",
    "POST /api/me/two-factor/confirm",
    "POST /api/me/two-factor/turn-off",
    "POST /api/users",
    "PATCH /api/users/{id}",
    "POST /api/users/{id}/password",
    "DELETE /api/users/{id}/two-factor",
];

/// Every operation in the OpenAPI document that isn't a `GET`, as
/// `"METHOD /path"`.
fn changing_routes() -> Vec<String> {
    let spec: Value = serde_json::from_str(&openapi_json()).unwrap();
    let mut routes = Vec::new();
    for (path, operations) in spec["paths"].as_object().unwrap() {
        for method in operations.as_object().unwrap().keys() {
            if ["put", "post", "patch", "delete"].contains(&method.as_str()) {
                routes.push(format!("{} {path}", method.to_uppercase()));
            }
        }
    }
    routes.sort();
    routes
}

#[test]
fn every_changing_route_is_classed() {
    let routes = changing_routes();
    for route in &routes {
        let recording = RECORDING.contains(&route.as_str());
        let not = NOT_RECORDING.contains(&route.as_str());
        assert!(
            recording || not,
            "{route} isn't classed: put it in tests/history.rs's RECORDING (it changes a Release, \
             Artist, Copy, Collection, Location or Media library, and records it with \
             history::Tracker) or NOT_RECORDING"
        );
        assert!(!(recording && not), "{route} is in both lists");
    }
    for route in RECORDING.iter().chain(&NOT_RECORDING) {
        assert!(
            routes.contains(&(*route).to_owned()),
            "{route} isn't in the OpenAPI document"
        );
    }
    for (route, file) in DRIVEN_ELSEWHERE.iter().chain(&NEED_A_SOURCE) {
        assert!(RECORDING.contains(route), "{route} doesn't record");
        let path = format!("{}/{file}", env!("CARGO_MANIFEST_DIR"));
        let source = std::fs::read_to_string(&path).unwrap_or_else(|_| panic!("no {file}"));
        let (_, uri) = route.split_once(' ').unwrap();
        let tail = uri.rsplit('}').next().unwrap();
        assert!(
            source.contains(tail.trim_start_matches('/')),
            "{file} doesn't drive {route}"
        );
    }
}

// ---- Helpers -----------------------------------------------------------------

async fn user(pool: &PgPool, subject: &str, admin: bool) -> User {
    let identity = Identity {
        issuer: "https://idp.example.test".to_owned(),
        subject: subject.to_owned(),
        name: format!("User {subject}"),
        email: None,
    };
    let user = auth::sign_in(pool, &identity).await.unwrap();
    if admin {
        users::set_admin(pool, user.id, true).await.unwrap();
    }
    auth::sign_in(pool, &identity).await.unwrap()
}

fn app(pool: &PgPool) -> axum::Router {
    support::app(pool.clone(), Auth::default())
}

/// A browser with `user`'s session.
async fn browser(pool: &PgPool, user: &User) -> Browser {
    let cookie = session::create(pool, user.id, support::SESSION_LIFETIME)
        .await
        .unwrap();
    let mut browser = Browser::new(app(pool));
    browser.cookies.insert(session::COOKIE.to_owned(), cookie);
    browser
}

/// A token of `user`'s with `scopes`, and its id.
async fn token(pool: &PgPool, user: &User, name: &str, scopes: Scopes) -> (i64, String) {
    let (made, token) = personal_tokens::create(pool, user.id, name, scopes)
        .await
        .unwrap();
    (made.id, token.into_string())
}

/// `method uri` with `body`, sent with `token`, as a script does.
async fn with_token(
    pool: &PgPool,
    method: &str,
    uri: &str,
    token: &str,
    body: Option<Value>,
) -> Response {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json");
    let body = body.map_or_else(Body::empty, |body| Body::from(body.to_string()));
    Browser::new(app(pool)).send(request, body).await
}

fn ok(response: &Response, what: &str) {
    assert!(
        response.status.is_success(),
        "{what}: {} {:?}",
        response.status,
        response.body
    );
}

async fn newest_set(pool: &PgPool) -> i64 {
    sqlx::query_scalar!(r#"SELECT coalesce(max(id), 0) AS "id!" FROM change_sets"#)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The Change sets made after `since`, each with its Changes, as an
/// Administrator reads them.
async fn sets_since(admin: &mut Browser, since: i64) -> Vec<Value> {
    let page = admin.get("/api/change-sets?limit=200").await;
    ok(&page, "the feed");
    page.body["change_sets"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|set| set["id"].as_i64().unwrap() > since)
        .cloned()
        .collect()
}

/// `fields` of a Change as `{field: [old, new]}`.
fn fields(change: &Value) -> serde_json::Map<String, Value> {
    change["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|field| {
            (
                field["field"].as_str().unwrap().to_owned(),
                json!([field["old"], field["new"]]),
            )
        })
        .collect()
}

fn release_input(title: &str, artist_id: i64) -> Value {
    json!({
        "title": {"original": title},
        "artist_credit": {"entries": [{"artist_id": artist_id}]},
        "date": "1999",
        "media": [{
            "position": 1,
            "tracks": [
                {"position": 1, "title": {"original": "One"}},
                {"position": 2, "title": {"original": "Two"}},
            ],
        }],
    })
}

// ---- The walk ----------------------------------------------------------------

/// Walking routes as a signed-in Administrator, checking what each recorded.
struct Walk<'a> {
    pool: &'a PgPool,
    browser: Browser,
    /// The routes walked so far.
    walked: Vec<String>,
}

impl Walk<'_> {
    /// Send `route` (`"METHOD /path"`) to `uri` with `body`, and check it
    /// made exactly one new Change set with a Change to each of `objects`
    /// (`("release", Some(id))`, or `None` for any of that kind). The
    /// response's body.
    async fn go(
        &mut self,
        route: &str,
        uri: &str,
        body: Option<Value>,
        objects: &[(&str, Option<i64>)],
    ) -> Value {
        let since = newest_set(self.pool).await;
        let (method, _) = route.split_once(' ').unwrap();
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/json");
        let sent = body.map_or_else(Body::empty, |body| Body::from(body.to_string()));
        let response = self.browser.send(request, sent).await;
        ok(&response, route);
        let sets = sets_since(&mut self.browser, since).await;
        assert_eq!(sets.len(), 1, "{route} made {} Change sets", sets.len());
        let changes = sets[0]["changes"].as_array().unwrap();
        for (object, id) in objects {
            assert!(
                changes.iter().any(|change| change["object"] == *object
                    && id.is_none_or(|id| change["object_id"] == id)),
                "{route} recorded no Change to {object} {id:?}: {changes:?}"
            );
        }
        self.walked.push(route.to_owned());
        response.body
    }
}

fn id(body: &Value) -> i64 {
    body["id"].as_i64().unwrap()
}

/// Every route in [`RECORDING`] that needs no Agent, source or image, once,
/// in an order that builds what the next needs.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn every_route_that_changes_the_collection_records_it(pool: PgPool) {
    let kim = user(&pool, "kim", true).await;
    let mut w = Walk {
        pool: &pool,
        browser: browser(&pool, &kim).await,
        walked: Vec::new(),
    };
    let artist = |name: &str| json!({"name": {"original": name}});

    let a = id(&w
        .go(
            "POST /api/artists",
            "/api/artists",
            Some(artist("First")),
            &[("artist", None)],
        )
        .await);
    let other = id(&w
        .go(
            "POST /api/artists",
            "/api/artists",
            Some(artist("Second")),
            &[("artist", None)],
        )
        .await);
    w.go(
        "PUT /api/artists/{id}",
        &format!("/api/artists/{a}"),
        Some(json!({"name": {"original": "First"}, "sort_name": "First, The"})),
        &[("artist", Some(a))],
    )
    .await;
    w.go(
        "POST /api/artists/{id}/variants",
        &format!("/api/artists/{a}/variants"),
        Some(json!({"variants": [{"tag": "ja-Latn", "value": "Fāsuto"}]})),
        &[("artist", Some(a))],
    )
    .await;
    let r = id(&w
        .go(
            "POST /api/releases",
            "/api/releases",
            Some(release_input("Album", other)),
            &[("release", None)],
        )
        .await);
    w.go(
        "PUT /api/releases/{id}",
        &format!("/api/releases/{r}"),
        Some(release_input("Album (Remaster)", other)),
        &[("release", Some(r))],
    )
    .await;
    // Merging the credited Artist into the other deletes it and changes the
    // Release; the kept one gains nothing here, so it has no Change.
    w.go(
        "POST /api/artists/{id}/merge",
        &format!("/api/artists/{other}/merge"),
        Some(json!({"into": a})),
        &[("artist", Some(other)), ("release", Some(r))],
    )
    .await;
    let c = id(&w
        .go(
            "POST /api/collections",
            "/api/collections",
            Some(json!({"name": "CDs"})),
            &[("collection", None)],
        )
        .await);
    w.go(
        "PUT /api/collections/{id}",
        &format!("/api/collections/{c}"),
        Some(json!({"name": "My CDs"})),
        &[("collection", Some(c))],
    )
    .await;
    w.go(
        "PUT /api/collections/{id}/sharing",
        &format!("/api/collections/{c}/sharing"),
        Some(json!({"household_access": "view"})),
        &[("collection", Some(c))],
    )
    .await;
    let l = id(&w
        .go(
            "POST /api/locations",
            "/api/locations",
            Some(json!({"name": "Shelf"})),
            &[("location", None)],
        )
        .await);
    w.go(
        "PUT /api/locations/{id}",
        &format!("/api/locations/{l}"),
        Some(json!({"name": "Shelf A"})),
        &[("location", Some(l))],
    )
    .await;
    let k = id(&w
        .go(
            "POST /api/copies",
            "/api/copies",
            Some(json!({"collection_id": c, "release_id": r, "location_id": l})),
            &[("copy", None)],
        )
        .await);
    w.go(
        "PUT /api/copies/{id}",
        &format!("/api/copies/{k}"),
        Some(json!({"collection_id": c, "location_id": l, "notes": "Signed"})),
        &[("copy", Some(k))],
    )
    .await;
    let added = w
        .go(
            "POST /api/copies/add",
            "/api/copies/add",
            Some(json!({"collection_id": c, "release_id": r})),
            &[("copy", None)],
        )
        .await;
    let added = id(&added["copy"]);
    // Undoing the add deletes the Copy it made.
    let add_set = newest_set(&pool).await;
    w.go(
        "POST /api/change-sets/{id}/undo",
        &format!("/api/change-sets/{add_set}/undo"),
        None,
        &[("copy", Some(added))],
    )
    .await;
    let second = id(&w
        .browser
        .post(
            "/api/copies",
            Some(json!({"collection_id": c, "release_id": r})),
        )
        .await
        .body);
    w.go(
        "POST /api/copies/delete",
        "/api/copies/delete",
        Some(json!({"copy_ids": [second]})),
        &[("copy", Some(second))],
    )
    .await;
    w.go(
        "DELETE /api/copies/{id}",
        &format!("/api/copies/{k}"),
        None,
        &[("copy", Some(k))],
    )
    .await;
    let second = id(&w
        .browser
        .post("/api/releases", Some(release_input("Second", a)))
        .await
        .body);
    w.go(
        "POST /api/releases/delete",
        "/api/releases/delete",
        Some(json!({"release_ids": [second]})),
        &[("release", Some(second))],
    )
    .await;
    w.go(
        "DELETE /api/releases/{id}",
        &format!("/api/releases/{r}"),
        None,
        &[("release", Some(r))],
    )
    .await;
    w.go(
        "DELETE /api/locations/{id}",
        &format!("/api/locations/{l}"),
        None,
        &[("location", Some(l))],
    )
    .await;
    w.go(
        "DELETE /api/collections/{id}",
        &format!("/api/collections/{c}"),
        None,
        &[("collection", Some(c))],
    )
    .await;
    let third = id(&w
        .browser
        .post("/api/artists", Some(artist("Third")))
        .await
        .body);
    w.go(
        "POST /api/artists/delete",
        "/api/artists/delete",
        Some(json!({"artist_ids": [third]})),
        &[("artist", Some(third))],
    )
    .await;
    w.go(
        "DELETE /api/artists/{id}",
        &format!("/api/artists/{a}"),
        None,
        &[("artist", Some(a))],
    )
    .await;

    for route in RECORDING {
        let elsewhere = DRIVEN_ELSEWHERE
            .iter()
            .chain(&NEED_A_SOURCE)
            .any(|(other, _)| *other == route);
        assert!(
            w.walked.iter().any(|walked| walked == route) || elsewhere,
            "{route} records but isn't walked: drive it here, or name the test that does in \
             DRIVEN_ELSEWHERE"
        );
    }
}

// ---- What a Change holds ------------------------------------------------------

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_change_holds_what_changed_and_a_set_who_made_it(pool: PgPool) {
    let kim = user(&pool, "kim", false).await;
    let mut b = browser(&pool, &kim).await;
    let artist = b
        .post("/api/artists", Some(json!({"name": {"original": "Band"}})))
        .await;
    let artist = artist.body["id"].as_i64().unwrap();
    let made = b
        .post("/api/releases", Some(release_input("Album", artist)))
        .await;
    ok(&made, "made");
    let id = made.body["id"].as_i64().unwrap();
    let mut changed = release_input("Album", artist);
    changed["label"] = json!("Label");
    changed["media"][0]["id"] = made.body["media"][0]["id"].clone();
    changed["media"][0]["tracks"][0]["id"] = made.body["media"][0]["tracks"][0]["id"].clone();
    changed["media"][0]["tracks"][0]["title"] = json!({"original": "Uno"});
    // Track 2 is left out: it goes.
    changed["media"][0]["tracks"].as_array_mut().unwrap().pop();
    ok(
        &b.put(&format!("/api/releases/{id}"), changed).await,
        "saved",
    );

    let history = b.get(&format!("/api/history/release/{id}")).await;
    ok(&history, "history");
    assert_eq!(history.body["total"], 2);
    assert_eq!(history.body["history_starts_here"], false);
    let sets = history.body["change_sets"].as_array().unwrap();
    let save = &sets[0];
    assert_eq!(save["via"], "web");
    assert_eq!(save["user"]["name"], "User kim");
    assert_eq!(save["user"]["id"], kim.id);
    assert!(save["token"].is_null());
    let change = &save["changes"][0];
    assert_eq!(change["action"], "changed");
    assert_eq!(change["revision"], 2);
    assert_eq!(change["label"], "Album");
    let medium = made.body["media"][0]["id"].as_i64().unwrap();
    let one = made.body["media"][0]["tracks"][0]["id"].as_i64().unwrap();
    let two = made.body["media"][0]["tracks"][1]["id"].as_i64().unwrap();
    let fields = fields(change);
    assert_eq!(
        fields["labels"],
        json!([[], [{"label": "Label", "catalogue_number": null}]])
    );
    assert_eq!(
        fields[&format!("track:{one}")][0]["title"]["original"],
        "One"
    );
    assert_eq!(
        fields[&format!("track:{one}")][1]["title"]["original"],
        "Uno"
    );
    assert_eq!(fields[&format!("track:{two}")][0]["medium_id"], medium);
    assert!(fields[&format!("track:{two}")][1].is_null());
    assert_eq!(fields.len(), 3, "{fields:?}");
    // The creation holds every field.
    let created = &sets[1]["changes"][0];
    assert_eq!(created["action"], "created");
    let all = self::fields(created);
    assert_eq!(all["title"][1]["original"], "Album");
    assert!(all.contains_key("notes"));
    assert!(all.contains_key(&format!("medium:{medium}")));

    // An object from before the history begins says so.
    let old = sqlx::query_scalar!("INSERT INTO locations (name) VALUES ('Old') RETURNING id")
        .fetch_one(&pool)
        .await
        .unwrap();
    let history = b.get(&format!("/api/history/location/{old}")).await;
    ok(&history, "an old Location");
    assert_eq!(history.body["total"], 0);
    assert_eq!(history.body["history_starts_here"], true);
    ok(
        &b.put(&format!("/api/locations/{old}"), json!({"name": "Older"}))
            .await,
        "renamed",
    );
    let history = b.get(&format!("/api/history/location/{old}")).await;
    assert_eq!(history.body["total"], 1);
    assert_eq!(history.body["history_starts_here"], true);
    assert_eq!(
        b.get("/api/history/location/999999").await.status,
        StatusCode::NOT_FOUND
    );
    // A deletion's Change holds the final state, and the history stays.
    ok(&b.delete(&format!("/api/locations/{old}")).await, "deleted");
    let history = b.get(&format!("/api/history/location/{old}")).await;
    ok(&history, "a deleted Location's history");
    let deleted = &history.body["change_sets"][0]["changes"][0];
    assert_eq!(deleted["action"], "deleted");
    assert_eq!(self::fields(deleted)["name"], json!(["Older", null]));
}

// ---- Visibility and token names ----------------------------------------------

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_history_is_seen_as_the_objects_are_and_token_names_by_their_user(pool: PgPool) {
    let kim = user(&pool, "kim", false).await;
    let sam = user(&pool, "sam", false).await;
    let root = user(&pool, "root", true).await;
    let mut kims = browser(&pool, &kim).await;
    let mut sams = browser(&pool, &sam).await;
    let mut admins = browser(&pool, &root).await;
    let artist = kims
        .post("/api/artists", Some(json!({"name": {"original": "Band"}})))
        .await;
    let artist = artist.body["id"].as_i64().unwrap();
    let release = kims
        .post("/api/releases", Some(release_input("Album", artist)))
        .await;
    let release = release.body["id"].as_i64().unwrap();
    let private = kims
        .post("/api/collections", Some(json!({"name": "Mine"})))
        .await;
    let private = private.body["id"].as_i64().unwrap();
    ok(
        &kims
            .put(
                &format!("/api/collections/{private}/sharing"),
                json!({"household_access": "hidden"}),
            )
            .await,
        "hidden",
    );
    let (token_id, token) = token(&pool, &kim, "script", Scopes::API).await;
    // One Change set that changes the catalogue and a hidden Copy: a token's.
    let copy = with_token(
        &pool,
        "POST",
        "/api/copies",
        &token,
        Some(json!({"collection_id": private, "release_id": release})),
    )
    .await;
    ok(&copy, "a hidden Copy");
    let copy = copy.body["id"].as_i64().unwrap();
    let renamed = with_token(
        &pool,
        "PUT",
        &format!("/api/artists/{artist}"),
        &token,
        Some(json!({"name": {"original": "The Band"}})),
    )
    .await;
    ok(&renamed, "renamed");

    // Sam sees the Artist's change but nothing of the hidden Collection.
    let feed = sams.get("/api/change-sets").await;
    ok(&feed, "Sam's feed");
    let seen: Vec<&Value> = feed.body["change_sets"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|set| set["changes"].as_array().unwrap())
        .collect();
    assert!(seen.iter().any(|change| change["object"] == "artist"));
    assert!(!seen.iter().any(|change| change["object"] == "copy"));
    assert!(
        !seen
            .iter()
            .any(|change| change["object_id"] == private && change["object"] == "collection")
    );
    assert_eq!(
        sams.get(&format!("/api/history/copy/{copy}")).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        sams.get(&format!("/api/history/collection/{private}"))
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    // The token's name is Kim's and the Administrator's to see.
    let by_token = |feed: &Value| {
        feed["change_sets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|set| set["via"] == "token")
            .cloned()
            .unwrap()
    };
    assert!(by_token(&feed.body)["token"].is_null());
    let kims_feed = kims.get("/api/change-sets").await;
    assert_eq!(by_token(&kims_feed.body)["token"]["name"], "script");
    assert_eq!(by_token(&kims_feed.body)["token"]["revoked"], false);
    let admins_feed = admins.get("/api/change-sets").await;
    assert_eq!(by_token(&admins_feed.body)["token"]["id"], token_id);
    // Kim sees the Copy; filtering by Kim's token is Kim's alone.
    let mine = kims
        .get(&format!("/api/change-sets?token_id={token_id}"))
        .await;
    assert_eq!(mine.body["total"], 2);
    assert!(
        mine.body["change_sets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|set| set["changes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|change| change["object"] == "copy"))
    );
    let theirs = sams
        .get(&format!("/api/change-sets?token_id={token_id}"))
        .await;
    assert_eq!(theirs.body["total"], 0);

    // A revoked token still shows, as revoked, with its name as it was.
    ok(
        &kims.delete(&format!("/api/me/tokens/{token_id}")).await,
        "revoked",
    );
    let kims_feed = kims.get("/api/change-sets").await;
    assert_eq!(by_token(&kims_feed.body)["token"]["name"], "script");
    assert_eq!(by_token(&kims_feed.body)["token"]["revoked"], true);

    // Each set counts the Changes its reader may see, by object and action.
    let counts = |feed: &Value, object: &str| {
        feed["change_sets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|set| set["via"] == "token" && set["changes"][0]["object"] == object)
            .map(|set| set["counts"].clone())
    };
    assert_eq!(
        counts(&kims_feed.body, "copy").unwrap(),
        json!([{"object": "copy", "action": "created", "count": 1}])
    );
    assert_eq!(
        counts(&feed.body, "artist").unwrap(),
        json!([{"object": "artist", "action": "changed", "count": 1}])
    );

    // The tokens to filter by: Kim's own, revoked too, and every one for an
    // Administrator.
    let tokens = kims.get("/api/change-sets/tokens").await;
    ok(&tokens, "Kim's tokens");
    assert_eq!(tokens.body.as_array().unwrap().len(), 1);
    assert_eq!(tokens.body[0]["id"], token_id);
    assert_eq!(tokens.body[0]["name"], "script");
    assert_eq!(tokens.body[0]["revoked"], true);
    assert_eq!(tokens.body[0]["user"]["id"], kim.id);
    assert_eq!(sams.get("/api/change-sets/tokens").await.body, json!([]));
    let every = admins.get("/api/change-sets/tokens").await;
    assert!(
        every
            .body
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["id"] == token_id)
    );

    // The filters.
    for (query, total) in [
        ("via=token", 2),
        ("via=mcp", 0),
        ("object=copy", 1),
        (&format!("user_id={}", sam.id) as &str, 0),
        ("since=2999-01-01T00:00:00Z", 0),
        ("until=2000-01-01T00:00:00Z", 0),
    ] {
        let page = kims.get(&format!("/api/change-sets?{query}")).await;
        ok(&page, query);
        assert_eq!(page.body["total"], total, "{query}");
    }
    let by_kim = kims
        .get(&format!("/api/change-sets?user_id={}", kim.id))
        .await;
    assert!(by_kim.body["total"].as_i64().unwrap() >= 5);
    assert_eq!(
        kims.get("/api/change-sets?via=nobody").await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        kims.get("/api/change-sets?limit=500").await.status,
        StatusCode::BAD_REQUEST
    );

    // A removed User's Change sets keep their name.
    let gone = user(&pool, "gone", false).await;
    let mut gones = browser(&pool, &gone).await;
    ok(
        &gones
            .post("/api/locations", Some(json!({"name": "Gone's"})))
            .await,
        "made",
    );
    sqlx::query!("DELETE FROM sessions WHERE user_id = $1", gone.id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query!("DELETE FROM users WHERE id = $1", gone.id)
        .execute(&pool)
        .await
        .unwrap();
    let feed = admins.get("/api/change-sets?object=location").await;
    let set = &feed.body["change_sets"][0];
    assert_eq!(set["user"]["name"], "User gone");
    assert_eq!(set["user"]["removed"], true);
    assert!(set["user"]["id"].is_null());
}

/// The ids of the Change sets `query` finds.
async fn found(browser: &mut Browser, query: &str) -> Vec<i64> {
    let page = browser.get(&format!("/api/change-sets?{query}")).await;
    ok(&page, query);
    let sets = page.body["change_sets"].as_array().unwrap();
    assert_eq!(page.body["total"], sets.len(), "{query}");
    sets.iter().map(id).collect()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_feed_is_filtered_by_a_name_its_reader_may_see(pool: PgPool) {
    let kim = user(&pool, "kim", false).await;
    let sam = user(&pool, "sam", false).await;
    let mut kims = browser(&pool, &kim).await;
    let mut sams = browser(&pool, &sam).await;
    let made = async |b: &mut Browser, path: &str, body: Value| {
        let response = b.post(path, Some(body)).await;
        ok(&response, path);
        (id(&response.body), newest_set(&pool).await)
    };
    let saved = async |b: &mut Browser, path: &str, body: Value| {
        ok(&b.put(path, body).await, path);
        newest_set(&pool).await
    };
    let gone = async |b: &mut Browser, path: &str| {
        ok(&b.delete(path).await, path);
        newest_set(&pool).await
    };

    let named = |original: &str, romaji: &str| json!({"original": original, "variants": [{"tag": "ja-Latn", "value": romaji}]});
    let (utada, artist_set) = made(
        &mut kims,
        "/api/artists",
        json!({"name": named("宇多田ヒカル", "Utada Hikaru"), "sort_name": "Utada, Hikaru"}),
    )
    .await;
    let mut input = release_input("Émigré", utada);
    let (release, release_set) = made(&mut kims, "/api/releases", input.clone()).await;
    input["title"] = named("初恋", "Hatsukoi");
    let renamed = saved(&mut kims, &format!("/api/releases/{release}"), input).await;
    let (shelf, shelf_set) = made(&mut kims, "/api/locations", json!({"name": "Shelf"})).await;

    // Every Change to an object by any name it has or had, ignoring case and
    // accents, in any Variant; a wildcard is only itself.
    for (q, sets) in [
        ("q=emigre", vec![renamed, release_set]),
        ("q=HATSU", vec![renamed, release_set]),
        ("q=%E5%88%9D%E6%81%8B", vec![renamed, release_set]),
        ("q=utada,", vec![artist_set]),
        ("q=hikaru&object=release", vec![]),
        ("q=shelf&object=location", vec![shelf_set]),
        ("q=%25", vec![]),
        ("q=_", vec![]),
        ("q=nothing", vec![]),
        ("q=emigre&order=asc", vec![release_set, renamed]),
        ("q=emigre&order=desc", vec![renamed, release_set]),
        ("q=%20", vec![shelf_set, renamed, release_set, artist_set]),
        (
            "order=asc",
            vec![artist_set, release_set, renamed, shelf_set],
        ),
    ] {
        assert_eq!(found(&mut sams, q).await, sets, "{q}");
    }
    let page = sams
        .get("/api/change-sets?order=asc&limit=1&offset=1")
        .await;
    assert_eq!(id(&page.body["change_sets"][0]), release_set);
    assert_eq!(page.body["total"], 4);
    let long = format!("/api/change-sets?q={}", "a".repeat(201));
    for refused in [&long, "/api/change-sets?order=newest"] {
        assert_eq!(sams.get(refused).await.status, StatusCode::BAD_REQUEST);
    }

    // Kim's hidden Collection and its Copy, by the Release's title too.
    let (hidden, collection_set) = made(
        &mut kims,
        "/api/collections",
        json!({"name": "Secret shelf"}),
    )
    .await;
    let hiding = saved(
        &mut kims,
        &format!("/api/collections/{hidden}/sharing"),
        json!({"household_access": "hidden"}),
    )
    .await;
    let (copy, copy_set) = made(
        &mut kims,
        "/api/copies",
        json!({"collection_id": hidden, "release_id": release}),
    )
    .await;
    assert_eq!(found(&mut kims, "q=secret").await, [hiding, collection_set]);
    assert_eq!(
        found(&mut kims, "q=hatsukoi").await,
        [copy_set, renamed, release_set]
    );
    assert_eq!(found(&mut sams, "q=secret").await, [] as [i64; 0]);
    assert_eq!(found(&mut sams, "q=shelf").await, [shelf_set]);
    assert_eq!(found(&mut sams, "q=hatsukoi").await, [renamed, release_set]);
    // A set both may see something of is found only by what each may see.
    sqlx::query("UPDATE changes SET change_set_id = $1 WHERE change_set_id = $2")
        .bind(shelf_set)
        .bind(collection_set)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(found(&mut kims, "q=secret").await, [hiding, shelf_set]);
    assert_eq!(found(&mut sams, "q=secret").await, [] as [i64; 0]);
    // The Change it found comes first, whatever was made before it.
    let page = kims.get("/api/change-sets?q=secret&order=asc").await;
    let changes = page.body["change_sets"][0]["changes"].as_array().unwrap();
    assert_eq!(changes[0]["label"], "Secret shelf");
    assert_eq!(changes[1]["label"], "Shelf");

    // Deleted, each is still found, by its Variants too.
    let copy_gone = gone(&mut kims, &format!("/api/copies/{copy}")).await;
    let release_gone = gone(&mut kims, &format!("/api/releases/{release}")).await;
    let artist_gone = gone(&mut kims, &format!("/api/artists/{utada}")).await;
    let shelf_gone = gone(&mut kims, &format!("/api/locations/{shelf}")).await;
    assert_eq!(
        found(&mut sams, "q=hatsukoi").await,
        [release_gone, renamed, release_set]
    );
    assert_eq!(
        found(&mut kims, "q=hatsukoi").await,
        [release_gone, copy_gone, copy_set, renamed, release_set]
    );
    assert_eq!(
        found(&mut sams, "q=utada+hikaru").await,
        [artist_gone, artist_set]
    );
    assert_eq!(found(&mut sams, "q=shelf").await, [shelf_gone, shelf_set]);
}

// ---- Undo --------------------------------------------------------------------

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn undo_puts_back_what_wasnt_changed_since(pool: PgPool) {
    let kim = user(&pool, "kim", false).await;
    let mut b = browser(&pool, &kim).await;
    let made = b
        .post("/api/locations", Some(json!({"name": "Shelf"})))
        .await;
    let id = made.body["id"].as_i64().unwrap();
    ok(
        &b.put(
            &format!("/api/locations/{id}"),
            json!({"name": "Shelf A", "notes": "By the door"}),
        )
        .await,
        "saved",
    );
    let edit = newest_set(&pool).await;
    // Someone changes the notes since.
    ok(
        &b.put(
            &format!("/api/locations/{id}"),
            json!({"name": "Shelf A", "notes": "By the window"}),
        )
        .await,
        "saved again",
    );
    let preview = b.get(&format!("/api/change-sets/{edit}/undo")).await;
    ok(&preview, "preview");
    assert_eq!(preview.body["possible"], true);
    let object = &preview.body["objects"][0];
    assert_eq!(object["action"], "put_back");
    assert_eq!(
        object["fields"],
        json!([{"field": "name", "old": "Shelf A", "new": "Shelf"}])
    );
    assert_eq!(object["left_out"][0]["field"], "notes");
    assert_eq!(object["left_out"][0]["reason"], "changed_since");

    let undone = b.post(&format!("/api/change-sets/{edit}/undo"), None).await;
    ok(&undone, "undone");
    let location = b.get(&format!("/api/locations/{id}")).await;
    assert_eq!(location.body["name"], "Shelf");
    assert_eq!(location.body["notes"], "By the window");
    assert_eq!(location.body["revision"], 4);
    // The undo is a Change set of its own, which says what it undoes.
    let undo = undone.body["change_set_id"].as_i64().unwrap();
    let set = b.get(&format!("/api/change-sets/{undo}")).await;
    assert_eq!(set.body["undoes"], edit);
    let set = b.get(&format!("/api/change-sets/{edit}")).await;
    assert_eq!(set.body["undone_by"], json!([undo]));
    // Undoing it again finds nothing left: the name isn't what it made.
    let again = b.get(&format!("/api/change-sets/{edit}/undo")).await;
    assert_eq!(again.body["possible"], false);
    assert_eq!(
        b.post(&format!("/api/change-sets/{edit}/undo"), None)
            .await
            .status,
        StatusCode::CONFLICT
    );
    // And the undo itself can be undone.
    ok(
        &b.post(&format!("/api/change-sets/{undo}/undo"), None).await,
        "redone",
    );
    assert_eq!(
        b.get(&format!("/api/locations/{id}")).await.body["name"],
        "Shelf A"
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn undoing_a_creation_deletes_it_unless_it_changed(pool: PgPool) {
    let kim = user(&pool, "kim", false).await;
    let mut b = browser(&pool, &kim).await;
    let artist = b
        .post("/api/artists", Some(json!({"name": {"original": "Band"}})))
        .await;
    let artist_set = newest_set(&pool).await;
    let artist = artist.body["id"].as_i64().unwrap();
    let made = b
        .post("/api/releases", Some(release_input("Album", artist)))
        .await;
    let release = made.body["id"].as_i64().unwrap();
    let release_set = newest_set(&pool).await;
    // The Release credits the Artist, so deleting the Artist is refused:
    // the undo says so, and changes nothing.
    let refused = b
        .post(&format!("/api/change-sets/{artist_set}/undo"), None)
        .await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{:?}", refused.body);
    // A Release changed since isn't deleted.
    let mut input = release_input("Album", artist);
    input["notes"] = json!("Changed");
    ok(
        &b.put(&format!("/api/releases/{release}"), input).await,
        "changed",
    );
    let preview = b.get(&format!("/api/change-sets/{release_set}/undo")).await;
    assert_eq!(preview.body["possible"], false);
    assert_eq!(
        preview.body["objects"][0]["left_out"][0]["reason"],
        "changed_since"
    );
    assert!(preview.body["objects"][0]["left_out"][0]["field"].is_null());
    // One that isn't is.
    let other = b
        .post("/api/releases", Some(release_input("Other", artist)))
        .await;
    let other = other.body["id"].as_i64().unwrap();
    let other_set = newest_set(&pool).await;
    let preview = b.get(&format!("/api/change-sets/{other_set}/undo")).await;
    assert_eq!(preview.body["objects"][0]["action"], "delete");
    ok(
        &b.post(&format!("/api/change-sets/{other_set}/undo"), None)
            .await,
        "undone",
    );
    assert_eq!(
        b.get(&format!("/api/releases/{other}")).await.status,
        StatusCode::NOT_FOUND
    );

    // A deletion is restored (#542; more in
    // `a_deletion_is_undone_bringing_back_each_object_with_its_id`).
    let location = b.post("/api/locations", Some(json!({"name": "Box"}))).await;
    let location = location.body["id"].as_i64().unwrap();
    ok(
        &b.delete(&format!("/api/locations/{location}")).await,
        "deleted",
    );
    let deletion = newest_set(&pool).await;
    let preview = b.get(&format!("/api/change-sets/{deletion}/undo")).await;
    assert_eq!(preview.body["possible"], true, "{:?}", preview.body);
    assert_eq!(preview.body["objects"][0]["action"], "restore");

    // Nor a Merge.
    let into = b
        .post("/api/artists", Some(json!({"name": {"original": "Band!"}})))
        .await;
    let into = into.body["id"].as_i64().unwrap();
    ok(
        &b.post(
            &format!("/api/artists/{artist}/merge"),
            Some(json!({"into": into})),
        )
        .await,
        "merged",
    );
    let merge = newest_set(&pool).await;
    let set = b.get(&format!("/api/change-sets/{merge}")).await;
    assert_eq!(set.body["run"], "merge");
    // A Merge is undone too (#741; more in
    // `a_merge_is_undone_bringing_back_the_artist_and_its_credits`).
    let preview = b.get(&format!("/api/change-sets/{merge}/undo")).await;
    assert_eq!(preview.body["possible"], true, "{:?}", preview.body);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn only_those_who_may_edit_everything_may_undo_and_never_read_only(pool: PgPool) {
    let kim = user(&pool, "kim", false).await;
    let sam = user(&pool, "sam", false).await;
    let mut kims = browser(&pool, &kim).await;
    let mut sams = browser(&pool, &sam).await;
    let artist = kims
        .post("/api/artists", Some(json!({"name": {"original": "Band"}})))
        .await;
    let artist = artist.body["id"].as_i64().unwrap();
    let release = kims
        .post("/api/releases", Some(release_input("Album", artist)))
        .await;
    let release = release.body["id"].as_i64().unwrap();
    let mine = kims
        .post("/api/collections", Some(json!({"name": "Mine"})))
        .await;
    let mine = mine.body["id"].as_i64().unwrap();
    ok(
        &kims
            .put(
                &format!("/api/collections/{mine}/sharing"),
                json!({"household_access": "view"}),
            )
            .await,
        "view only",
    );
    let copy = kims
        .post(
            "/api/copies",
            Some(json!({"collection_id": mine, "release_id": release})),
        )
        .await;
    let copy = copy.body["id"].as_i64().unwrap();
    ok(
        &kims
            .put(
                &format!("/api/copies/{copy}"),
                json!({"collection_id": mine, "notes": "Mine"}),
            )
            .await,
        "noted",
    );
    let edit = newest_set(&pool).await;
    // Sam may see it but not change it.
    let preview = sams.get(&format!("/api/change-sets/{edit}/undo")).await;
    ok(&preview, "Sam's preview");
    assert_eq!(preview.body["possible"], false);
    assert_eq!(
        sams.post(&format!("/api/change-sets/{edit}/undo"), None)
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    // A Read-only token of Kim's previews, but can't undo.
    let (_, reader) = token(
        &pool,
        &kim,
        "reader",
        Scopes {
            read_only: true,
            ..Scopes::API
        },
    )
    .await;
    let preview = with_token(
        &pool,
        "GET",
        &format!("/api/change-sets/{edit}/undo"),
        &reader,
        None,
    )
    .await;
    assert_eq!(preview.body["possible"], true);
    let refused = with_token(
        &pool,
        "POST",
        &format!("/api/change-sets/{edit}/undo"),
        &reader,
        None,
    )
    .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert_eq!(refused.body["message"], auth::READ_ONLY);
    // Kim may.
    ok(
        &kims
            .post(&format!("/api/change-sets/{edit}/undo"), None)
            .await,
        "undone",
    );
    assert!(kims.get(&format!("/api/copies/{copy}")).await.body["notes"].is_null());
}

// ---- MCP ---------------------------------------------------------------------

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_agent_reads_its_own_work_and_undoes_it_after_a_preview(pool: PgPool) {
    let server = Server::start(support::state(pool.clone())).await;
    let kim = support::mcp::user(&server.state, "kim", false).await;
    let agent = server
        .client(&support::mcp::token(&server.state, &kim, "agent", MCP).await)
        .await;
    let made = agent
        .call("create_location", json!({"name": "Shelf"}))
        .await;
    let id = made["id"].as_i64().unwrap();
    agent
        .call("update_location", json!({"id": id, "name": "Shelf A"}))
        .await;
    let mine = agent.call("get_history", json!({"mine": true})).await;
    assert_eq!(mine["total"], 2);
    let edit = &mine["change_sets"][0];
    assert_eq!(edit["via"], "mcp");
    assert_eq!(edit["tool"], "update_location");
    assert_eq!(edit["token"], "agent");
    assert_eq!(
        edit["changes"][0]["fields"]["name"],
        json!({"old": "Shelf", "new": "Shelf A"})
    );
    assert_eq!(
        edit["changes"][0]["url"],
        format!("http://localhost/locations?location={id}")
    );
    let history = agent
        .call("get_history", json!({"object": "location", "id": id}))
        .await;
    assert_eq!(history["total"], 2);
    let edit = edit["id"].as_i64().unwrap();
    let one = agent
        .call("get_history", json!({"change_set_id": edit}))
        .await;
    assert_eq!(one["change_set"]["id"], edit);

    // The preview first; nothing changes until it is confirmed.
    let preview = agent
        .call("undo_change_set", json!({"change_set_id": edit}))
        .await;
    assert_eq!(preview["undone"], false);
    assert_eq!(preview["possible"], true);
    assert_eq!(
        preview["objects"][0]["fields"]["name"],
        json!({"now": "Shelf A", "becomes": "Shelf"})
    );
    let read = agent.call("list_locations", json!({})).await;
    assert!(read.to_string().contains("Shelf A"));
    let undone = agent
        .call(
            "undo_change_set",
            json!({"change_set_id": edit, "confirm": true}),
        )
        .await;
    assert_eq!(undone["undone"], true);
    let undo = undone["undone_by"].as_i64().unwrap();
    let set = agent
        .call("get_history", json!({"change_set_id": undo}))
        .await;
    assert_eq!(set["change_set"]["undoes"], edit);
    assert_eq!(set["change_set"]["tool"], "undo_change_set");

    // A deletion, previewed and undone the same way (#542): the Copy comes
    // back with its id.
    let mut b = browser(&server.state.db, &kim).await;
    let artist = self::id(
        &b.post("/api/artists", Some(json!({"name": {"original": "Band"}})))
            .await
            .body,
    );
    let release = self::id(
        &b.post("/api/releases", Some(release_input("Album", artist)))
            .await
            .body,
    );
    let collection = self::id(
        &b.post("/api/collections", Some(json!({"name": "Mine"})))
            .await
            .body,
    );
    let added = agent
        .call(
            "add_copy",
            json!({"collection_id": collection, "release_id": release, "notes": "Kept"}),
        )
        .await;
    let copy = added["id"].as_i64().unwrap();
    agent.call("delete_copy", json!({"id": copy})).await;
    let mine = agent.call("get_history", json!({"mine": true})).await;
    let deletion = mine["change_sets"][0]["id"].as_i64().unwrap();
    assert_eq!(mine["change_sets"][0]["tool"], "delete_copy");
    let preview = agent
        .call("undo_change_set", json!({"change_set_id": deletion}))
        .await;
    assert_eq!(preview["possible"], true, "{preview}");
    assert_eq!(preview["objects"][0]["action"], "restore");
    let undone = agent
        .call(
            "undo_change_set",
            json!({"change_set_id": deletion, "confirm": true}),
        )
        .await;
    assert_eq!(undone["undone"], true);
    let back = b.get(&format!("/api/copies/{copy}")).await;
    ok(&back, "restored");
    assert_eq!(back.body["notes"], "Kept");

    // A Merge too (#741): the merged Artist back, crediting the Release
    // again.
    let other = self::id(
        &b.post("/api/artists", Some(json!({"name": {"original": "Band!"}})))
            .await
            .body,
    );
    agent
        .call("merge_artists", json!({"id": artist, "into": other}))
        .await;
    let mine = agent.call("get_history", json!({"mine": true})).await;
    let merge = mine["change_sets"][0]["id"].as_i64().unwrap();
    let preview = agent
        .call("undo_change_set", json!({"change_set_id": merge}))
        .await;
    assert_eq!(preview["possible"], true, "{preview}");
    let undone = agent
        .call(
            "undo_change_set",
            json!({"change_set_id": merge, "confirm": true}),
        )
        .await;
    assert_eq!(undone["undone"], true);
    ok(
        &b.get(&format!("/api/artists/{artist}")).await,
        "the Artist back",
    );
    let credited = b.get(&format!("/api/releases/{release}")).await;
    assert_eq!(
        credited.body["artist_credit"]["entries"][0]["artist"]["id"],
        artist
    );

    // A Read-only token reads the history, but isn't offered the undo.
    let reader = server
        .client(
            &support::mcp::token(
                &server.state,
                &kim,
                "reader",
                Scopes {
                    read_only: true,
                    ..MCP
                },
            )
            .await,
        )
        .await;
    let offered = reader.tool_names().await;
    assert!(offered.contains(&"get_history".to_owned()));
    assert!(!offered.contains(&"undo_change_set".to_owned()));
    let refused = reader
        .call_error(
            "undo_change_set",
            json!({"change_set_id": undo, "confirm": true}),
        )
        .await;
    assert_eq!(refused["code"], "forbidden");
}

/// Undo the Change set `set`, previewed first: the preview.
async fn undo(b: &mut Browser, set: i64) -> Value {
    let preview = b.get(&format!("/api/change-sets/{set}/undo")).await;
    ok(&preview, "the preview");
    assert_eq!(preview.body["possible"], true, "{:?}", preview.body);
    let undone = b.post(&format!("/api/change-sets/{set}/undo"), None).await;
    ok(&undone, "the undo");
    preview.body
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_deletion_is_undone_bringing_back_each_object_with_its_id(pool: PgPool) {
    let admin = user(&pool, "ana", true).await;
    let kim = user(&pool, "kim", false).await;
    let mut b = browser(&pool, &admin).await;

    // A Location, back with its id; undone again, nothing is left to do.
    let shelf = b
        .post(
            "/api/locations",
            Some(json!({"name": "Shelf", "notes": "Top"})),
        )
        .await;
    let shelf = id(&shelf.body);
    let boxed = b
        .post(
            "/api/locations",
            Some(json!({"name": "Box", "parent_id": shelf})),
        )
        .await;
    let boxed = id(&boxed.body);
    ok(
        &b.delete(&format!("/api/locations/{boxed}")).await,
        "deleted",
    );
    let deleted = newest_set(&pool).await;
    let preview = undo(&mut b, deleted).await;
    assert_eq!(preview["objects"][0]["action"], "restore");
    let back = b.get(&format!("/api/locations/{boxed}")).await;
    ok(&back, "restored");
    assert_eq!(back.body["name"], "Box");
    assert_eq!(back.body["parent_id"], shelf);
    let undone_by = newest_set(&pool).await;
    let set = b.get(&format!("/api/change-sets/{undone_by}")).await;
    assert_eq!(set.body["undoes"], deleted);
    let again = b.get(&format!("/api/change-sets/{deleted}/undo")).await;
    assert_eq!(again.body["possible"], false);
    assert_eq!(
        again.body["objects"][0]["left_out"][0]["reason"],
        "restored_since"
    );
    // Its history goes on from its deletion: made, deleted, made again.
    let history = b.get(&format!("/api/history/location/{boxed}")).await;
    assert_eq!(history.body["change_sets"].as_array().unwrap().len(), 3);

    // A name taken since refuses it, saying so.
    ok(
        &b.delete(&format!("/api/locations/{boxed}")).await,
        "deleted",
    );
    let deleted = newest_set(&pool).await;
    ok(
        &b.post(
            "/api/locations",
            Some(json!({"name": "box", "parent_id": shelf})),
        )
        .await,
        "another Box",
    );
    let preview = b.get(&format!("/api/change-sets/{deleted}/undo")).await;
    assert_eq!(preview.body["possible"], false);
    assert_eq!(
        preview.body["refused"],
        "Box can't be restored: another Location there has its name now"
    );
    let refused = b
        .post(&format!("/api/change-sets/{deleted}/undo"), None)
        .await;
    assert_eq!(refused.status, StatusCode::CONFLICT);

    // Two Artists deleted at once come back together; a Release with its
    // Media and Tracks, their ids too.
    let one = id(&b
        .post("/api/artists", Some(json!({"name": {"original": "One"}})))
        .await
        .body);
    let two = id(&b
        .post(
            "/api/artists",
            Some(json!({"name": {"original": "Two"}, "sort_name": "Two, The"})),
        )
        .await
        .body);
    ok(
        &b.post(
            "/api/artists/delete",
            Some(json!({"artist_ids": [one, two]})),
        )
        .await,
        "deleted both",
    );
    let both = newest_set(&pool).await;
    let preview = undo(&mut b, both).await;
    assert_eq!(preview["objects"].as_array().unwrap().len(), 2);
    let restored = b.get(&format!("/api/artists/{two}")).await;
    ok(&restored, "Two");
    assert_eq!(restored.body["sort_name"], "Two, The");
    ok(&b.get(&format!("/api/artists/{one}")).await, "One");

    let release = b
        .post("/api/releases", Some(release_input("Album", one)))
        .await;
    let release_id = id(&release.body);
    let medium = release.body["media"][0]["id"].clone();
    let tracks: Vec<Value> = release.body["media"][0]["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|track| track["id"].clone())
        .collect();
    ok(
        &b.delete(&format!("/api/releases/{release_id}")).await,
        "deleted",
    );
    let deleted = newest_set(&pool).await;
    undo(&mut b, deleted).await;
    let back = b.get(&format!("/api/releases/{release_id}")).await;
    ok(&back, "restored");
    assert_eq!(back.body["title"]["original"], "Album");
    assert_eq!(back.body["date"], "1999");
    assert_eq!(back.body["media"][0]["id"], medium);
    let back_tracks: Vec<Value> = back.body["media"][0]["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|track| track["id"].clone())
        .collect();
    assert_eq!(back_tracks, tracks);
    assert_eq!(
        back.body["artist_credit"]["entries"][0]["artist"]["id"],
        one
    );

    // A Release whose Artist was deleted since can't come back.
    let solo = id(&b
        .post("/api/artists", Some(json!({"name": {"original": "Solo"}})))
        .await
        .body);
    let lonely = id(&b
        .post("/api/releases", Some(release_input("Lonely", solo)))
        .await
        .body);
    ok(
        &b.delete(&format!("/api/releases/{lonely}")).await,
        "deleted",
    );
    let deleted = newest_set(&pool).await;
    ok(
        &b.delete(&format!("/api/artists/{solo}")).await,
        "Artist deleted",
    );
    let preview = b.get(&format!("/api/change-sets/{deleted}/undo")).await;
    assert_eq!(preview.body["possible"], false);
    assert!(
        preview.body["refused"]
            .as_str()
            .unwrap()
            .contains(&format!("Artist {solo}, whom it credits, has been deleted")),
        "{:?}",
        preview.body
    );

    // A Collection shared with Kim, and a Copy in it with its conditions
    // and Location: the Copy by itself, then the Collection.
    let shelf_collection = b
        .post("/api/collections", Some(json!({"name": "Vinyl"})))
        .await;
    let collection = id(&shelf_collection.body);
    ok(
        &b.put(
            &format!("/api/collections/{collection}/sharing"),
            json!({"household_access": "view", "grants": [{"user_id": kim.id, "access": "edit"}]}),
        )
        .await,
        "shared",
    );
    let copy = b
        .post(
            "/api/copies",
            Some(json!({
                "collection_id": collection,
                "release_id": release_id,
                "location_id": shelf,
                "sleeve_condition": "NM",
                "notes": "Signed",
                "discs": [{"medium_id": medium, "media_condition": "VG+"}],
            })),
        )
        .await;
    ok(&copy, "a Copy");
    let copy_id = id(&copy.body);
    ok(
        &b.delete(&format!("/api/copies/{copy_id}")).await,
        "deleted",
    );
    let deleted = newest_set(&pool).await;
    // Kim may edit the Collection, so Kim may bring it back.
    let mut k = browser(&pool, &kim).await;
    undo(&mut k, deleted).await;
    let back = b.get(&format!("/api/copies/{copy_id}")).await;
    ok(&back, "restored");
    assert_eq!(back.body["location_id"], shelf);
    assert_eq!(back.body["notes"], "Signed");
    assert_eq!(back.body["sleeve_condition"], "NM");
    assert_eq!(back.body["discs"][0]["media_condition"], "VG+");

    ok(
        &b.delete(&format!("/api/copies/{copy_id}")).await,
        "deleted again",
    );
    ok(
        &b.delete(&format!("/api/collections/{collection}")).await,
        "Collection deleted",
    );
    let deleted = newest_set(&pool).await;
    // Kim doesn't own it, and with it gone sees nothing of it, so may not.
    let preview = k.get(&format!("/api/change-sets/{deleted}/undo")).await;
    assert_eq!(preview.status, StatusCode::NOT_FOUND, "{:?}", preview.body);
    undo(&mut b, deleted).await;
    let sharing = b
        .get(&format!("/api/collections/{collection}/sharing"))
        .await;
    ok(&sharing, "restored");
    assert_eq!(sharing.body["household_access"], "view");
    assert_eq!(sharing.body["grants"][0]["user"]["id"], kim.id);
    assert_eq!(sharing.body["grants"][0]["access"], "edit");

    // A Media library, and the Collection default its deletion cleared:
    // put back, unless it was changed since.
    let (agent, _) = agents::create(
        &pool,
        agents::NewAgent {
            name: "nas".to_owned(),
            can_rip: false,
            can_host_media_libraries: true,
        },
    )
    .await
    .unwrap();
    sqlx::query("UPDATE agents SET allowed_library_roots = '{/srv/music}' WHERE id = $1")
        .bind(agent.id)
        .execute(&pool)
        .await
        .unwrap();
    let library = b
        .post(
            "/api/media-libraries",
            Some(
                json!({"name": "Lossless", "agent_id": agent.id, "root_path": "/srv/music/a",
                        "scan_schedule": {"every": "daily"}}),
            ),
        )
        .await;
    ok(&library, "a library");
    let library = id(&library.body);
    let other = b
        .post(
            "/api/media-libraries",
            Some(json!({"name": "Lossy", "agent_id": agent.id, "root_path": "/srv/music/b"})),
        )
        .await;
    let other = id(&other.body);
    let defaults = |name: &str| json!({"name": name, "default_media_library_id": library});
    let first = id(&b
        .post("/api/collections", Some(defaults("First")))
        .await
        .body);
    let second = id(&b
        .post("/api/collections", Some(defaults("Second")))
        .await
        .body);
    ok(
        &b.delete(&format!("/api/media-libraries/{library}")).await,
        "deleted",
    );
    let deleted = newest_set(&pool).await;
    ok(
        &b.put(
            &format!("/api/collections/{second}"),
            json!({"name": "Second", "default_media_library_id": other}),
        )
        .await,
        "changed since",
    );
    let preview = undo(&mut b, deleted).await;
    let second_left = preview["objects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|object| object["object"] == "collection" && object["id"] == second)
        .unwrap();
    assert_eq!(second_left["left_out"][0]["reason"], "changed_since");
    let back = b.get(&format!("/api/media-libraries/{library}")).await;
    ok(&back, "restored");
    assert_eq!(back.body["root_path"], "/srv/music/a");
    assert_eq!(back.body["scan_schedule"]["every"], "daily");
    let first = b.get(&format!("/api/collections/{first}")).await;
    assert_eq!(first.body["default_media_library_id"], library);
    let second = b.get(&format!("/api/collections/{second}")).await;
    assert_eq!(second.body["default_media_library_id"], other);
}

/// An Artist named `name`, with a `ja-Latn` Variant and, if given, a
/// MusicBrainz artist ID.
async fn artist_with(b: &mut Browser, name: &str, musicbrainz_id: Option<&str>) -> i64 {
    let made = b
        .post(
            "/api/artists",
            Some(json!({
                "name": {"original": name, "variants": [{"tag": "ja-Latn", "value": format!("{name} (Latn)")}]},
                "musicbrainz_id": musicbrainz_id,
            })),
        )
        .await;
    ok(&made, "an Artist");
    id(&made.body)
}

/// A Release titled `title` crediting `artist`, on it and on its second
/// Track.
async fn credited(b: &mut Browser, title: &str, artist: i64) -> i64 {
    let made = b
        .post(
            "/api/releases",
            Some(json!({
                "title": {"original": title},
                "artist_credit": {"entries": [{"artist_id": artist}]},
                "media": [{"position": 1, "tracks": [
                    {"position": 1, "title": {"original": "One"}},
                    {"position": 2, "title": {"original": "Two"},
                     "artist_credit": {"entries": [{"artist_id": artist}]}},
                ]}],
            })),
        )
        .await;
    ok(&made, "a Release");
    id(&made.body)
}

/// Who the Release `release` credits, on it and on its second Track: each
/// Artist's id and the name it is credited as.
async fn credits_of(b: &mut Browser, release: i64) -> (Value, Value, Value) {
    let got = b.get(&format!("/api/releases/{release}")).await;
    ok(&got, "the Release");
    let entry = &got.body["artist_credit"]["entries"][0];
    let track = &got.body["media"][0]["tracks"][1]["artist_credit"]["entries"][0];
    (
        entry["artist"]["id"].clone(),
        entry["credited_name"].clone(),
        track["artist"]["id"].clone(),
    )
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_merge_is_undone_bringing_back_the_artist_and_its_credits(pool: PgPool) {
    let kim = user(&pool, "kim", false).await;
    let mut b = browser(&pool, &kim).await;
    let mbid = "11111111-2222-4333-8444-555555555555";
    let merged = artist_with(&mut b, "Hikaru", Some(mbid)).await;
    let kept = artist_with(&mut b, "宇多田", None).await;
    let first = credited(&mut b, "First", merged).await;
    let second = credited(&mut b, "Second", merged).await;
    let merge = |into: i64| json!({"into": into});

    // Merged: the credits name the kept Artist, as the merged one's name;
    // it has the MusicBrainz ID.
    ok(
        &b.post(&format!("/api/artists/{merged}/merge"), Some(merge(kept)))
            .await,
        "merged",
    );
    let set = newest_set(&pool).await;
    let (artist, name, track) = credits_of(&mut b, first).await;
    assert_eq!((artist, track), (json!(kept), json!(kept)));
    assert_eq!(name["original"], "Hikaru");
    assert_eq!(
        b.get(&format!("/api/artists/{kept}")).await.body["musicbrainz_id"],
        mbid
    );

    // Undone with nothing edited since: the Artist with its id, names and
    // link; every credit names it again, without a credited name.
    let preview = undo(&mut b, set).await;
    let actions: Vec<(&str, &str)> = preview["objects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|object| {
            (
                object["object"].as_str().unwrap(),
                object["action"].as_str().unwrap(),
            )
        })
        .collect();
    assert!(actions.contains(&("artist", "restore")), "{actions:?}");
    assert!(actions.contains(&("release", "put_back")), "{actions:?}");
    let back = b.get(&format!("/api/artists/{merged}")).await;
    ok(&back, "restored");
    assert_eq!(back.body["musicbrainz_id"], mbid);
    assert_eq!(back.body["name"]["original"], "Hikaru");
    assert_eq!(back.body["name"]["variants"][0]["value"], "Hikaru (Latn)");
    let kept_now = b.get(&format!("/api/artists/{kept}")).await;
    assert_eq!(kept_now.body["musicbrainz_id"], Value::Null);
    assert!(
        !kept_now.body.to_string().contains("Hikaru (Latn)"),
        "{:?}",
        kept_now.body
    );
    for release in [first, second] {
        assert_eq!(
            credits_of(&mut b, release).await,
            (json!(merged), Value::Null, json!(merged))
        );
    }

    // Merged again, and one Release's credit edited since: that one is left
    // out, saying so, and still names the kept Artist.
    ok(
        &b.post(&format!("/api/artists/{merged}/merge"), Some(merge(kept)))
            .await,
        "merged again",
    );
    let set = newest_set(&pool).await;
    let mut edit = b.get(&format!("/api/releases/{second}")).await.body;
    edit["artist_credit"] =
        json!({"entries": [{"artist_id": kept, "credited_name": {"original": "U."}}]});
    edit["media"][0]["tracks"][1]["artist_credit"] = json!({"entries": [{"artist_id": kept}]});
    let body = json!({
        "title": edit["title"],
        "artist_credit": edit["artist_credit"],
        "media": [{"id": edit["media"][0]["id"], "position": 1, "tracks": edit["media"][0]["tracks"].as_array().unwrap().iter().map(|track| json!({
            "id": track["id"], "position": track["position"], "title": {"original": track["title"]["original"]},
            "artist_credit": if track["position"] == 2 { json!({"entries": [{"artist_id": kept}]}) } else { Value::Null },
        })).collect::<Vec<_>>()}],
    });
    ok(
        &b.put(&format!("/api/releases/{second}"), body).await,
        "edited since",
    );
    let preview = undo(&mut b, set).await;
    let left = preview["objects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|object| object["object"] == "release" && object["id"] == second)
        .unwrap();
    assert!(
        left["left_out"]
            .as_array()
            .unwrap()
            .iter()
            .any(|left| left["field"] == "artist_credit" && left["reason"] == "changed_since"),
        "{left}"
    );
    assert_eq!(credits_of(&mut b, first).await.0, json!(merged));
    assert_eq!(credits_of(&mut b, second).await.0, json!(kept));

    // Merged, then the kept Artist merged on into a third: undoing the
    // first Merge can't bring the Artist back, its link being the third's.
    ok(
        &b.post(&format!("/api/artists/{merged}/merge"), Some(merge(kept)))
            .await,
        "merged a third time",
    );
    let set = newest_set(&pool).await;
    let third = artist_with(&mut b, "Utada", None).await;
    ok(
        &b.post(&format!("/api/artists/{kept}/merge"), Some(merge(third)))
            .await,
        "merged on",
    );
    let preview = b.get(&format!("/api/change-sets/{set}/undo")).await;
    assert_eq!(preview.body["possible"], false);
    assert_eq!(
        preview.body["refused"],
        "Hikaru can't be restored: another Artist has its MusicBrainz ID now"
    );
}
