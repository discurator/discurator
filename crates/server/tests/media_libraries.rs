//! Media libraries: a test Agent reports the roots it allows, and libraries
//! are created under them (and refused elsewhere), flagged when the Agent
//! stops allowing their root, set as a Collection's default, and preview
//! how they would name a Release.

use crate::support;

use axum::http::StatusCode;
use discurator_protocol::{AgentMessage, Status};
use discurator_server::{
    agents::{self, NewAgent},
    connections::Heartbeat,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{
    Browser, EventStream,
    agent::{Server, TestAgent},
};

/// An Agent that can host Media libraries, connected; its id.
async fn host(server: &Server, name: &str) -> (i64, TestAgent) {
    let (agent, token) = agents::create(
        &server.state.db,
        NewAgent {
            name: name.to_owned(),
            can_rip: false,
            can_host_media_libraries: true,
        },
    )
    .await
    .unwrap();
    let (connected, _) = server.connect(&token.into_string()).await;
    (agent.id, connected)
}

/// The Agent reports `roots`; waits until the server has stored them.
async fn allow(server: &Server, agent: &mut TestAgent, agent_id: i64, roots: &[&str]) {
    agent
        .send(&AgentMessage::Status(Status {
            allowed_library_roots: Some(roots.iter().map(|root| (*root).to_owned()).collect()),
            ..Status::default()
        }))
        .await;
    let wanted = json!(roots);
    for _ in 0..100 {
        if server.agent_record(agent_id).await["allowed_library_roots"] == wanted {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("the server never stored the roots {wanted}");
}

async fn create(browser: &mut Browser, body: Value) -> (StatusCode, Value) {
    let response = browser.post("/api/media-libraries", Some(body)).await;
    (response.status, response.body)
}

async fn created(browser: &mut Browser, body: Value) -> Value {
    let (status, body) = create(browser, body).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    body
}

fn library(name: &str, agent_id: i64, root: &str) -> Value {
    json!({"name": name, "agent_id": agent_id, "root_path": root})
}

fn id(value: &Value) -> i64 {
    value["id"].as_i64().unwrap()
}

/// The next event, which must be `agent_changed` for the Agent.
async fn agent_changed(events: &mut EventStream, agent_id: i64) {
    let (_, event) = events.next_event().await;
    assert_eq!(
        event,
        json!({"type": "agent_changed", "agent_id": agent_id})
    );
}

/// The next event, which must be `media_library_changed` for `library`.
async fn library_changed(events: &mut EventStream, library: i64, agent_id: i64) {
    let (_, event) = events.next_event().await;
    assert_eq!(
        event,
        json!({"type": "media_library_changed", "media_library_id": library, "agent_id": agent_id})
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_library_is_created_under_an_allowed_root(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (agent_id, mut agent) = host(&server, "nas").await;
    allow(&server, &mut agent, agent_id, &["/srv/music"]).await;
    let mut browser = server.browser();
    let mut events = server.events().await;

    let library = created(
        &mut browser,
        library(" Lossless ", agent_id, "/srv/music//lossless/"),
    )
    .await;
    assert_eq!(library["name"], "Lossless");
    assert_eq!(library["agent_id"], agent_id);
    assert_eq!(library["root_path"], "/srv/music/lossless");
    assert_eq!(library["root_allowed"], true);
    assert_eq!(library["holding_count"], 0);
    assert_eq!(
        library["folder_pattern"],
        "{album_artist}/<{year} - >{album}"
    );
    assert_eq!(library["medium_pattern"], "CD{disc}");
    assert_eq!(library["track_pattern"], "{track:02} - {title}");
    assert_eq!(library["path_variants"], json!([]));
    assert_eq!(library["tag_variants"], json!([]));
    assert_eq!(library["embed_front_cover"], true);
    library_changed(&mut events, id(&library), agent_id).await;

    let got = browser
        .get(&format!("/api/media-libraries/{}", id(&library)))
        .await;
    assert_eq!(got.status, StatusCode::OK);
    assert_eq!(got.body, library);

    // The root itself can be a library too, on another Agent.
    let (other_id, mut other) = host(&server, "desktop").await;
    allow(&server, &mut other, other_id, &["/srv/music"]).await;
    let whole = created(
        &mut browser,
        json!({
            "name": "Everything",
            "agent_id": other_id,
            "root_path": "/srv/music",
            "medium_pattern": "",
            "track_pattern": "{disc}-{track:02} {title}",
            "path_variants": ["ja-Latn", "*-Latn"],
            "tag_variants": ["original"],
            "embed_front_cover": false,
        }),
    )
    .await;
    assert_eq!(whole["path_variants"], json!(["ja-Latn", "*-Latn"]));
    assert_eq!(whole["tag_variants"], json!(["original"]));
    assert_eq!(whole["embed_front_cover"], false);

    let all = browser.get("/api/media-libraries").await;
    assert_eq!(all.body, json!([whole, library]));
    let one_agents = browser
        .get(&format!("/api/media-libraries?agent_id={agent_id}"))
        .await;
    assert_eq!(one_agents.body, json!([library]));
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_root_outside_the_allowlist_is_refused(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (agent_id, mut agent) = host(&server, "nas").await;
    let mut browser = server.browser();

    // Before the Agent has said anything.
    let (status, body) = create(&mut browser, library("A", agent_id, "/srv/music")).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["code"], "unprocessable");
    assert!(
        body["message"].as_str().unwrap().contains("hasn't said"),
        "{body}"
    );

    allow(&server, &mut agent, agent_id, &[]).await;
    let (status, body) = create(&mut browser, library("A", agent_id, "/srv/music")).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(
        body["message"].as_str().unwrap().contains("anywhere"),
        "{body}"
    );

    allow(&server, &mut agent, agent_id, &["/srv/music", "/mnt/usb"]).await;
    for outside in ["/srv/musicals", "/srv", "/home/kim/music", "/"] {
        let (status, body) = create(&mut browser, library("A", agent_id, outside)).await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{outside}: {body}"
        );
        assert_eq!(
            body["message"],
            format!(
                "the Agent \"nas\" doesn't allow Media libraries in {outside}, only under \
                 /srv/music, /mnt/usb"
            )
        );
    }
    for malformed in ["srv/music", "/srv/music/../../etc", ""] {
        let (status, body) = create(&mut browser, library("A", agent_id, malformed)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{malformed}: {body}");
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .starts_with("the root path"),
            "{body}"
        );
    }
    let (status, body) = create(&mut browser, library("A", 999_999, "/srv/music")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["message"], "there is no Agent 999999");
    assert_eq!(
        browser.get("/api/media-libraries").await.body,
        json!([]),
        "nothing was created"
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_agent_without_the_capability_is_refused(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    // Registered as a ripper only.
    let (agent_id, token) = server.register("ripper").await;
    let (mut agent, _) = server.connect(&token).await;
    allow(&server, &mut agent, agent_id, &["/srv/music"]).await;
    let mut browser = server.browser();
    let (status, body) = create(&mut browser, library("A", agent_id, "/srv/music")).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(
        body["message"],
        "the Agent \"ripper\" can't host Media libraries"
    );

    // Given the capability, it can; and then can't lose it, or be deleted,
    // while it has one.
    let changed = browser
        .patch(
            &format!("/api/agents/{agent_id}"),
            json!({"can_host_media_libraries": true}),
        )
        .await;
    assert_eq!(changed.status, StatusCode::OK);
    created(&mut browser, library("A", agent_id, "/srv/music")).await;
    let refused = browser
        .patch(
            &format!("/api/agents/{agent_id}"),
            json!({"can_host_media_libraries": false, "name": "renamed"}),
        )
        .await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
    assert!(
        refused.body["message"]
            .as_str()
            .unwrap()
            .contains("1 Media library"),
        "{}",
        refused.body
    );
    let unchanged = server.agent_record(agent_id).await;
    assert_eq!(unchanged["name"], "ripper", "the whole change was refused");
    assert_eq!(unchanged["can_host_media_libraries"], true);
    let deleted = browser.delete(&format!("/api/agents/{agent_id}")).await;
    assert_eq!(deleted.status, StatusCode::CONFLICT, "{}", deleted.body);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn overlapping_roots_on_one_agent_are_refused(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (agent_id, mut agent) = host(&server, "nas").await;
    allow(&server, &mut agent, agent_id, &["/srv"]).await;
    let mut browser = server.browser();
    created(&mut browser, library("Music", agent_id, "/srv/music")).await;

    for (root, overlapping) in [
        ("/srv/music", "the same"),
        ("/srv/music/", "the same, written differently"),
        ("/srv/music/lossless", "inside it"),
        ("/srv", "around it"),
    ] {
        let (status, body) = create(&mut browser, library("Other", agent_id, root)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{overlapping}: {body}");
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains("\"Music\" is in /srv/music"),
            "{body}"
        );
    }
    // Next to it is fine.
    created(&mut browser, library("Musicals", agent_id, "/srv/musicals")).await;
    // As is the same path on another Agent's machine.
    let (other_id, mut other) = host(&server, "desktop").await;
    allow(&server, &mut other, other_id, &["/srv"]).await;
    created(&mut browser, library("Desktop", other_id, "/srv/music")).await;
    // Names are unique whatever the Agent.
    let (status, body) = create(&mut browser, library("music", other_id, "/srv/elsewhere")).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body["message"].as_str().unwrap().contains("named"),
        "{body}"
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_root_the_agent_stops_allowing_is_flagged_not_deleted(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (agent_id, mut agent) = host(&server, "nas").await;
    allow(&server, &mut agent, agent_id, &["/srv/music", "/mnt/usb"]).await;
    let mut browser = server.browser();
    let music = created(&mut browser, library("Music", agent_id, "/srv/music/flac")).await;
    let usb = created(&mut browser, library("USB", agent_id, "/mnt/usb")).await;
    let mut events = server.events().await;

    allow(&server, &mut agent, agent_id, &["/mnt/usb"]).await;
    // The Agent's roots changed, and only the library whose flag did.
    agent_changed(&mut events, agent_id).await;
    library_changed(&mut events, id(&music), agent_id).await;
    assert!(events.is_quiet().await);
    let flagged = browser
        .get(&format!("/api/media-libraries/{}", id(&music)))
        .await
        .body;
    assert_eq!(flagged["root_allowed"], false);
    assert_eq!(
        browser
            .get(&format!("/api/media-libraries/{}", id(&usb)))
            .await
            .body["root_allowed"],
        true
    );

    // It can still be edited in place, but not moved somewhere disallowed.
    let mut renamed = library("Music (offline)", agent_id, "/srv/music/flac");
    let response = browser
        .put(
            &format!("/api/media-libraries/{}", id(&music)),
            renamed.clone(),
        )
        .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.body);
    assert_eq!(response.body["name"], "Music (offline)");
    assert_eq!(response.body["root_allowed"], false);
    library_changed(&mut events, id(&music), agent_id).await;
    renamed["root_path"] = json!("/srv/music/other");
    let response = browser
        .put(
            &format!("/api/media-libraries/{}", id(&music)),
            renamed.clone(),
        )
        .await;
    assert_eq!(response.status, StatusCode::UNPROCESSABLE_ENTITY);
    // Moved under an allowed root, it is allowed again.
    renamed["root_path"] = json!("/mnt/usb/music");
    let response = browser
        .put(
            &format!("/api/media-libraries/{}", id(&music)),
            renamed.clone(),
        )
        .await;
    assert_eq!(response.status, StatusCode::CONFLICT, "inside USB's root");

    // Allowing it again unflags it.
    allow(&server, &mut agent, agent_id, &["/mnt/usb", "/srv/music/"]).await;
    agent_changed(&mut events, agent_id).await;
    library_changed(&mut events, id(&music), agent_id).await;
    assert_eq!(
        browser
            .get(&format!("/api/media-libraries/{}", id(&music)))
            .await
            .body["root_allowed"],
        true
    );
    // A status without the roots says nothing about them.
    agent.send(&AgentMessage::Status(Status::default())).await;
    assert!(events.is_quiet().await);
    assert_eq!(
        server.agent_record(agent_id).await["allowed_library_roots"],
        json!(["/mnt/usb", "/srv/music/"])
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_collection_names_its_default_library(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (agent_id, mut agent) = host(&server, "nas").await;
    allow(&server, &mut agent, agent_id, &["/srv/music"]).await;
    let mut browser = server.browser();
    let lossless = created(&mut browser, library("Lossless", agent_id, "/srv/music")).await;

    let collection = browser
        .post(
            "/api/collections",
            Some(json!({"name": "CDs", "default_media_library_id": id(&lossless)})),
        )
        .await;
    assert_eq!(
        collection.status,
        StatusCode::CREATED,
        "{}",
        collection.body
    );
    assert_eq!(collection.body["default_media_library_id"], id(&lossless));
    let collection_id = id(&collection.body);
    let path = format!("/api/collections/{collection_id}");

    // Left out, it stays; null clears it.
    let renamed = browser.put(&path, json!({"name": "Compact discs"})).await;
    assert_eq!(renamed.body["default_media_library_id"], id(&lossless));
    let cleared = browser
        .put(
            &path,
            json!({"name": "CDs", "default_media_library_id": null}),
        )
        .await;
    assert_eq!(cleared.body["default_media_library_id"], Value::Null);
    let other = browser
        .post("/api/collections", Some(json!({"name": "Records"})))
        .await;
    assert_eq!(other.body["default_media_library_id"], Value::Null);
    let missing = browser
        .put(
            &path,
            json!({"name": "CDs", "default_media_library_id": 999_999}),
        )
        .await;
    assert_eq!(missing.status, StatusCode::BAD_REQUEST, "{}", missing.body);
    assert_eq!(missing.body["message"], "there is no Media library 999999");

    // Deleting the library clears the default, and says so.
    browser
        .put(
            &path,
            json!({"name": "CDs", "default_media_library_id": id(&lossless)}),
        )
        .await;
    let mut events = server.events().await;
    let deleted = browser
        .delete(&format!("/api/media-libraries/{}", id(&lossless)))
        .await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT);
    assert_eq!(
        events.next_event().await.1,
        json!({"type": "media_library_deleted", "media_library_id": id(&lossless), "agent_id": agent_id})
    );
    assert_eq!(
        events.next_event().await.1,
        json!({"type": "collection_changed", "collection_id": collection_id})
    );
    assert_eq!(
        browser.get(&path).await.body["default_media_library_id"],
        Value::Null
    );
    let again = browser
        .delete(&format!("/api/media-libraries/{}", id(&lossless)))
        .await;
    assert_eq!(again.status, StatusCode::NOT_FOUND);
    // With no libraries left, the Agent can go.
    let gone = browser.delete(&format!("/api/agents/{agent_id}")).await;
    assert_eq!(gone.status, StatusCode::NO_CONTENT, "{}", gone.body);
}

/// 宇多田ヒカル's First Love, two discs, with romanised Variants.
async fn release(browser: &mut Browser) -> i64 {
    let artist = browser
        .post(
            "/api/artists",
            Some(json!({
                "name": {"original": "宇多田ヒカル", "variants": [{"tag": "ja-Latn", "value": "Utada Hikaru"}]},
                "sort_name": "Utada, Hikaru",
            })),
        )
        .await;
    assert_eq!(artist.status, StatusCode::CREATED, "{}", artist.body);
    let release = browser
        .post(
            "/api/releases",
            Some(json!({
                "title": {"original": "初恋", "variants": [{"tag": "ja-Latn", "value": "Hatsukoi"}]},
                "artist_credit": {"entries": [{"artist_id": id(&artist.body)}]},
                "date": "2018-06-27",
                "media": [
                    {"position": 1, "tracks": [
                        {"position": 1, "title": {"original": "Play A Love Song"}},
                        {"position": 2, "title": {"original": "あなた", "variants": [{"tag": "ja-Latn", "value": "Anata"}]}},
                    ]},
                    {"position": 2, "title": {"original": "ボーナス", "variants": [{"tag": "ja-Latn", "value": "Bonus"}]}, "tracks": [
                        {"position": 1, "title": {"original": "初恋: Live?"}},
                    ]},
                ],
            })),
        )
        .await;
    assert_eq!(release.status, StatusCode::CREATED, "{}", release.body);
    id(&release.body)
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_preview_names_paths_and_tags_with_their_own_variants(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let release_id = release(&mut browser).await;

    let preview = browser
        .post(
            "/api/media-libraries/preview",
            Some(json!({
                "release_id": release_id,
                "path_variants": ["ja-Latn"],
                "tag_variants": ["original"],
            })),
        )
        .await;
    assert_eq!(preview.status, StatusCode::OK, "{}", preview.body);
    assert_eq!(preview.body["folder"], "Utada Hikaru/2018 - Hatsukoi");
    let paths: Vec<&str> = preview.body["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["path"].as_str().unwrap())
        .collect();
    assert_eq!(
        paths,
        [
            "Utada Hikaru/2018 - Hatsukoi/CD1/01 - Play A Love Song.flac",
            "Utada Hikaru/2018 - Hatsukoi/CD1/02 - Anata.flac",
            // No Variant, so the Original, made safe.
            "Utada Hikaru/2018 - Hatsukoi/CD2/01 - 初恋 - Live.flac",
        ]
    );
    // Tags keep the Originals, unsanitised.
    assert_eq!(
        preview.body["files"][1]["tags"],
        json!({
            "album": "初恋",
            "album_artist": "宇多田ヒカル",
            "title": "あなた",
            "artist": "宇多田ヒカル",
            "disc_subtitle": null,
        })
    );
    assert_eq!(preview.body["files"][2]["tags"]["title"], "初恋: Live?");
    assert_eq!(
        preview.body["files"][2]["tags"]["disc_subtitle"],
        "ボーナス"
    );
    assert_eq!(preview.body["collisions"], json!([]));

    // A second Holding in the same folder, told apart.
    let second = browser
        .post(
            "/api/media-libraries/preview",
            Some(json!({
                "release_id": release_id,
                "folder_pattern": "{album}",
                "medium_pattern": "",
                "track_pattern": "{disc}{track:02} {title}",
                "holding": 2,
            })),
        )
        .await;
    assert_eq!(second.status, StatusCode::OK, "{}", second.body);
    assert_eq!(
        second.body["files"][2]["path"],
        "初恋 [2]/201 初恋 - Live.flac"
    );

    // A saved library previews with its own settings.
    let (agent_id, mut agent) = host(&server, "nas").await;
    allow(&server, &mut agent, agent_id, &["/srv/music"]).await;
    let mut body = library("Romanised", agent_id, "/srv/music");
    body["path_variants"] = json!(["*-Latn"]);
    body["folder_pattern"] = json!("{album_artist} - {album}");
    let saved = created(&mut browser, body).await;
    let preview = browser
        .get(&format!(
            "/api/media-libraries/{}/preview?release_id={release_id}",
            id(&saved)
        ))
        .await;
    assert_eq!(preview.status, StatusCode::OK, "{}", preview.body);
    assert_eq!(preview.body["folder"], "Utada Hikaru - Hatsukoi");
    assert_eq!(preview.body["files"][0]["tags"]["album"], "初恋");

    for missing in [
        format!(
            "/api/media-libraries/{}/preview?release_id=999999",
            id(&saved)
        ),
        format!("/api/media-libraries/999999/preview?release_id={release_id}"),
    ] {
        assert_eq!(
            browser.get(&missing).await.status,
            StatusCode::NOT_FOUND,
            "{missing}"
        );
    }
    let unknown = browser
        .post(
            "/api/media-libraries/preview",
            Some(json!({"release_id": 999_999})),
        )
        .await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn patterns_and_variants_are_checked_on_save(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (agent_id, mut agent) = host(&server, "nas").await;
    allow(&server, &mut agent, agent_id, &["/srv/music"]).await;
    let mut browser = server.browser();
    for (field, value, message) in [
        (
            "folder_pattern",
            json!("{albumartist}"),
            "the folder pattern: `{albumartist}` isn't a field",
        ),
        (
            "folder_pattern",
            json!("{album}: {title}"),
            "the folder pattern: `:` isn't allowed",
        ),
        (
            "track_pattern",
            json!("{title}"),
            "the track pattern: it must have `{track}` or `{track_number}`",
        ),
        (
            "medium_pattern",
            json!("Disc"),
            "the Medium pattern: it must have `{disc}`",
        ),
        ("path_variants", json!(["klingon-x"]), "path_variants"),
        (
            "tag_variants",
            json!(["original", "ja"]),
            "comes after `original`",
        ),
    ] {
        let mut body = library("A", agent_id, "/srv/music");
        body[field] = value;
        let (status, body) = create(&mut browser, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field}: {body}");
        assert!(
            body["message"].as_str().unwrap().contains(message),
            "{field}: {body}"
        );
    }
    // The preview checks them the same way.
    let preview = browser
        .post(
            "/api/media-libraries/preview",
            Some(json!({"release_id": 1, "track_pattern": "{track:2}"})),
        )
        .await;
    assert_eq!(preview.status, StatusCode::BAD_REQUEST, "{}", preview.body);
    assert!(
        preview.body["message"]
            .as_str()
            .unwrap()
            .starts_with("the track pattern"),
        "{}",
        preview.body
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_holding_number_always_shows(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (agent_id, mut agent) = host(&server, "nas").await;
    allow(&server, &mut agent, agent_id, &["/srv/music"]).await;
    let mut browser = server.browser();
    let release_id = release(&mut browser).await;

    // Sharing an optional part, `{holding}` would go with the barcode, which
    // the Release hasn't got: refused on save, and in a preview.
    let shared = "{album}< ({barcode} {holding})>";
    let mut body = library("A", agent_id, "/srv/music");
    body["folder_pattern"] = json!(shared);
    let (status, refusal) = create(&mut browser, body).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refusal}");
    assert!(
        refusal["message"]
            .as_str()
            .unwrap()
            .starts_with("the folder pattern: `{holding}` must be in an optional part of its own"),
        "{refusal}"
    );
    let preview = browser
        .post(
            "/api/media-libraries/preview",
            Some(json!({"release_id": release_id, "folder_pattern": shared, "holding": 2})),
        )
        .await;
    assert_eq!(preview.status, StatusCode::BAD_REQUEST, "{}", preview.body);

    // A library saved with one before still previews, and its second
    // Holding still gets a folder of its own.
    let saved = id(&created(&mut browser, library("Old", agent_id, "/srv/music")).await);
    sqlx::query("UPDATE media_libraries SET folder_pattern = $1 WHERE id = $2")
        .bind(shared)
        .bind(saved)
        .execute(&pool)
        .await
        .unwrap();
    let mut folders = Vec::new();
    for holding in 1..=3 {
        let preview = browser
            .get(&format!(
                "/api/media-libraries/{saved}/preview?release_id={release_id}&holding={holding}"
            ))
            .await;
        assert_eq!(preview.status, StatusCode::OK, "{}", preview.body);
        folders.push(preview.body["folder"].as_str().unwrap().to_owned());
    }
    assert_eq!(folders, ["初恋", "初恋 [2]", "初恋 [3]"]);
}
