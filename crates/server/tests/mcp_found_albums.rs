//! The MCP tools for Media libraries and Found albums (#1094): who is
//! offered them, and listing, reading, choosing, confirming, ignoring and
//! matching again, on Found albums written by hand.

use crate::support;

use discurator_server::{auth, personal_tokens::Scopes};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::mcp::{MCP, Server, token, user};

const READING: [&str; 3] = [
    "list_media_libraries",
    "list_found_albums",
    "get_found_album",
];
const CHANGING: [&str; 5] = [
    "match_found_albums",
    "choose_for_found_albums",
    "confirm_found_albums",
    "ignore_found_albums",
    "unignore_found_albums",
];

/// A Read-only MCP token.
const READER: Scopes = Scopes {
    read_only: true,
    ..MCP
};

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn only_admins_are_offered_them_and_read_only_tokens_only_the_reading_ones(pool: PgPool) {
    let server = Server::start(support::state(pool)).await;
    let kim = user(&server.state, "kim", false).await;
    let alex = user(&server.state, "alex", true).await;

    // An Administrator's token has them all.
    let admins = server
        .client(&token(&server.state, &alex, "agent", MCP).await)
        .await;
    let offered = admins.tool_names().await;
    for tool in READING.iter().chain(&CHANGING) {
        assert!(
            offered.contains(&(*tool).to_owned()),
            "{tool} in {offered:?}"
        );
    }

    // An Administrator's Read-only token only the reading ones.
    let readers = server
        .client(&token(&server.state, &alex, "reader", READER).await)
        .await;
    let offered = readers.tool_names().await;
    for tool in READING {
        assert!(offered.contains(&tool.to_owned()), "{tool} in {offered:?}");
    }
    for tool in CHANGING {
        assert!(!offered.contains(&tool.to_owned()), "{tool} in {offered:?}");
        let refused = readers
            .call_error(tool, json!({"media_library_id": 1, "ids": [1]}))
            .await;
        assert_eq!(refused["code"], "forbidden", "{tool}");
        assert_eq!(refused["message"], auth::READ_ONLY, "{tool}");
    }

    // A User who isn't an Administrator none, and is refused as the REST API
    // refuses them.
    let users = server
        .client(&token(&server.state, &kim, "agent", MCP).await)
        .await;
    let offered = users.tool_names().await;
    for tool in READING.iter().chain(&CHANGING) {
        assert!(
            !offered.contains(&(*tool).to_owned()),
            "{tool} in {offered:?}"
        );
        let refused = users
            .call_error(tool, json!({"media_library_id": 1, "id": 1, "ids": [1]}))
            .await;
        assert_eq!(refused["code"], "forbidden", "{tool}");
        assert_eq!(refused["message"], auth::ADMIN_ONLY, "{tool}");
    }
}

/// An Agent and its Media library; the library's id.
async fn library(pool: &PgPool) -> i64 {
    let agent: i64 = sqlx::query_scalar(
        "INSERT INTO agents (name, can_rip, can_host_media_libraries, token_hash) \
         VALUES ('nas', false, true, '\\x00') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query_scalar(
        "INSERT INTO media_libraries (name, agent_id, root_path, folder_pattern, medium_pattern, \
         track_pattern) VALUES ('Lossless', $1, '/music', '{album}', 'CD{disc}', '{track:02} - {title}') \
         RETURNING id",
    )
    .bind(agent)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// A Release of two Tracks here; its id.
async fn release(pool: &PgPool) -> i64 {
    let artist: discurator_server::artists::ArtistInput =
        serde_json::from_value(json!({"name": {"original": "Kai Lindqvist Trio"}})).unwrap();
    let artist = discurator_server::artists::create(pool, &artist)
        .await
        .unwrap();
    let input: discurator_server::releases::ReleaseInput = serde_json::from_value(json!({
        "title": {"original": "Ghost Notes"},
        "artist_credit": {"entries": [{"artist_id": artist.id}]},
        "media": [{"position": 1, "tracks": (1..=2).map(|n| json!({
            "position": n, "title": {"original": format!("Track {n}")}, "length_ms": 180_000,
        })).collect::<Vec<_>>()}],
    }))
    .unwrap();
    discurator_server::releases::create(pool, &input)
        .await
        .unwrap()
        .id
}

/// A Found album of two FLAC tracks in `folder`, matched with
/// `suggestions` (`None`: not matched yet); its id.
async fn found_album(pool: &PgPool, library: i64, folder: &str, suggestions: Option<Value>) -> i64 {
    let album: i64 = sqlx::query_scalar(
        "INSERT INTO found_albums (media_library_id, folder, title, album_artist, track_count, \
         disc_count, duration_ms, size, formats, suggestions, matched_at, logs) \
         VALUES ($1, $2, $2, 'Kai Lindqvist Trio', 2, 1, 360000, 2000, '{flac}', $3, \
         CASE WHEN $3::jsonb IS NULL THEN NULL ELSE now() END, $4) RETURNING id",
    )
    .bind(library)
    .bind(folder)
    .bind(suggestions)
    .bind(json!([{
        "path": format!("{folder}/rip.log"),
        "disc_id": "lwHl8fGzJyLXQR33ug60E8jhf4k-",
        "log": {"engine": "eac", "drive": "PLEXTOR PX-W4824A", "read_offset": 30,
                "range": false, "tracks": [
                    {"number": 1, "test_crc": 1234, "copy_crc": 1234, "errors": false,
                     "accuraterip": {"accurate": true, "confidence": 5, "text": "Accurately ripped"}},
                    {"number": 2, "test_crc": 99, "copy_crc": 98, "errors": true},
                ]},
    }]))
    .fetch_one(pool)
    .await
    .unwrap();
    for track in 1..=2 {
        sqlx::query(
            "INSERT INTO found_album_files (found_album_id, path, kind, size, sha256, tags, \
             track, disc, audio_format, audio) \
             VALUES ($1, $2, 'track', 1000, $3, $4, $5, 1, 'flac', \
             '{\"duration_ms\": 180000, \"sample_rate\": 44100, \"lossless\": true}')",
        )
        .bind(album)
        .bind(format!("{folder}/{track:02}.flac"))
        .bind(format!("{album:032}{track:032}"))
        .bind(json!([
            {"name": "ALBUM", "value": folder},
            {"name": "ALBUMARTIST", "value": "Kai Lindqvist Trio"},
            {"name": "TITLE", "value": format!("Track {track}")},
            {"name": "TRACKNUMBER", "value": track.to_string()},
            {"name": "GENRE", "value": "Jazz"},
            {"name": "GENRE", "value": "Nordic"},
        ]))
        .bind(track)
        .execute(pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO found_album_files (found_album_id, path, kind, size, sha256, tags) \
         VALUES ($1, $2, 'extra', 10, $3, '[]')",
    )
    .bind(album)
    .bind(format!("{folder}/rip.log"))
    .bind(format!("{album:032}{:032}", 99))
    .execute(pool)
    .await
    .unwrap();
    album
}

fn suggestion(release: i64, strength: &str) -> Value {
    json!([{
        "source": "discurator", "release_id": release, "title": "Ghost Notes",
        "artist": "Kai Lindqvist Trio", "track_count": 2, "matched_by": "names",
        "strength": strength, "why": "its artist, title and track lengths",
    }])
}

fn ids(list: &Value) -> Vec<i64> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|item| item["id"].as_i64().unwrap())
        .collect()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn found_albums_are_listed_read_chosen_for_confirmed_and_ignored(pool: PgPool) {
    let library = library(&pool).await;
    let release = release(&pool).await;
    let strong = found_album(
        &pool,
        library,
        "Ghost Notes",
        Some(suggestion(release, "strong")),
    )
    .await;
    let weak = found_album(
        &pool,
        library,
        "Ghost Notes (Live)",
        Some(suggestion(release, "weak")),
    )
    .await;
    let nothing = found_album(&pool, library, "Unknown", Some(json!([]))).await;
    let server = Server::start(support::state(pool.clone())).await;
    let alex = user(&server.state, "alex", true).await;
    let client = server
        .client(&token(&server.state, &alex, "agent", MCP).await)
        .await;

    // The library, with what waits for review.
    let libraries = client.call("list_media_libraries", json!({})).await;
    let listed = &libraries["media_libraries"][0];
    assert_eq!(listed["id"], library, "{libraries}");
    assert_eq!(listed["name"], "Lossless");
    assert_eq!(listed["agent"]["name"], "nas");
    assert_eq!(listed["agent"]["online"], false);
    assert_eq!(listed["holdings"], 0);
    assert_eq!(listed["found_albums_waiting"], 3);
    assert_eq!(listed["found_albums_waiting_strong"], 1);
    assert!(
        listed["url"]
            .as_str()
            .unwrap()
            .ends_with(&format!("/media-libraries/{library}"))
    );

    // Its Found albums, by strength, by nothing matched, and by words.
    let page = client
        .call("list_found_albums", json!({"media_library_id": library}))
        .await;
    assert_eq!(page["total"], 3, "{page}");
    assert_eq!(page["next"], Value::Null);
    let page = client
        .call(
            "list_found_albums",
            json!({"media_library_id": library, "strength": "strong"}),
        )
        .await;
    assert_eq!(ids(&page["found_albums"]), [strong], "{page}");
    let listed = &page["found_albums"][0];
    assert_eq!(listed["folder"], "Ghost Notes");
    assert_eq!(listed["tracks"], 2);
    assert_eq!(listed["formats"], json!(["flac"]));
    assert_eq!(listed["best"]["release_id"], release);
    assert_eq!(listed["best"]["strength"], "strong");
    assert_eq!(listed["best"]["why"], "its artist, title and track lengths");
    assert_eq!(listed["proposal"]["release"]["release_id"], release);
    assert_eq!(listed["proposal"]["strong"], true);
    assert_eq!(listed["proposal"]["copy"]["kind"], "holding_only");
    assert!(
        listed["url"]
            .as_str()
            .unwrap()
            .ends_with(&format!("/media-libraries/{library}/scan?album={strong}"))
    );
    let page = client
        .call(
            "list_found_albums",
            json!({"media_library_id": library, "strength": "none"}),
        )
        .await;
    assert_eq!(ids(&page["found_albums"]), [nothing], "{page}");
    let page = client
        .call(
            "list_found_albums",
            json!({"media_library_id": library, "q": "live"}),
        )
        .await;
    assert_eq!(ids(&page["found_albums"]), [weak], "{page}");

    // One, with its tracks' tags, its other files, its log's claims and
    // every suggestion.
    let album = client.call("get_found_album", json!({"id": strong})).await;
    assert_eq!(album["tracks"].as_array().unwrap().len(), 2, "{album}");
    let first = &album["tracks"][0];
    assert_eq!(first["path"], "Ghost Notes/01.flac");
    assert_eq!(first["duration_ms"], 180_000);
    assert_eq!(first["tags"]["TITLE"], "Track 1");
    assert_eq!(first["tags"]["GENRE"], json!(["Jazz", "Nordic"]));
    assert_eq!(album["other_files"][0]["path"], "Ghost Notes/rip.log");
    let log = &album["logs"][0];
    assert_eq!(log["disc_id"], "lwHl8fGzJyLXQR33ug60E8jhf4k-");
    assert_eq!(log["read_offset"], 30);
    assert_eq!(log["tracks"][0]["test_matches_copy"], true);
    assert_eq!(log["tracks"][0]["accuraterip"], true);
    assert_eq!(log["tracks"][1]["test_matches_copy"], false);
    assert_eq!(log["tracks"][1]["errors"], true);
    assert_eq!(album["suggestions"][0]["release_id"], release);
    assert!(
        album["suggestions"][0]["url"]
            .as_str()
            .unwrap()
            .ends_with(&format!("/releases/{release}"))
    );

    // Choosing: the Release for the one matching found nothing for, then
    // back to its proposal, which has none.
    let chosen = client
        .call(
            "choose_for_found_albums",
            json!({"media_library_id": library, "ids": [nothing],
                   "release": {"from": "release", "release_id": release}}),
        )
        .await;
    assert_eq!(
        chosen["found_albums"][0]["proposal"]["release"]["release_id"], release,
        "{chosen}"
    );
    assert_eq!(chosen["found_albums"][0]["release_chosen"], true);
    let back = client
        .call(
            "choose_for_found_albums",
            json!({"media_library_id": library, "ids": [nothing], "release": null}),
        )
        .await;
    assert_eq!(
        back["found_albums"][0]["proposal"]["release"],
        Value::Null,
        "{back}"
    );
    assert_eq!(back["found_albums"][0]["release_chosen"], false);
    let refused = client
        .call_error(
            "choose_for_found_albums",
            json!({"media_library_id": library, "ids": [nothing]}),
        )
        .await;
    assert_eq!(refused["code"], "bad_request", "{refused}");

    // Confirming: only the ids given, at most 50; one with no Release to
    // go by is skipped, saying why.
    let refused = client
        .call_error(
            "confirm_found_albums",
            json!({"media_library_id": library, "ids": (1..=51).collect::<Vec<i64>>()}),
        )
        .await;
    assert_eq!(refused["code"], "bad_request", "{refused}");
    let refused = client
        .call_error(
            "confirm_found_albums",
            json!({"media_library_id": library, "ids": []}),
        )
        .await;
    assert_eq!(refused["code"], "bad_request", "{refused}");
    let done = client
        .call(
            "confirm_found_albums",
            json!({"media_library_id": library, "ids": [strong, nothing]}),
        )
        .await;
    let confirmed = &done["confirmed"][0];
    assert_eq!(confirmed["found_album_id"], strong, "{done}");
    assert_eq!(confirmed["release"]["id"], release);
    assert_eq!(confirmed["release"]["created"], false);
    assert_eq!(confirmed["copy"], Value::Null);
    let holding = confirmed["holding_id"].as_i64().unwrap();
    assert_eq!(done["skipped"][0]["found_album_id"], nothing);
    assert!(done["skipped"][0]["why"].as_str().is_some());
    let release_of: i64 = sqlx::query_scalar("SELECT release_id FROM holdings WHERE id = $1")
        .bind(holding)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(release_of, release);
    // The weak one wasn't confirmed: it wasn't given.
    let state: String = sqlx::query_scalar("SELECT state::text FROM found_albums WHERE id = $1")
        .bind(weak)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(state, "pending");

    // Ignoring and un-ignoring; a confirmed one can't be ignored.
    let ignored = client
        .call("ignore_found_albums", json!({"ids": [weak, strong]}))
        .await;
    assert_eq!(ids(&ignored["ignored"]), [weak], "{ignored}");
    assert_eq!(ignored["ignored"][0]["state"], "ignored");
    assert_eq!(ignored["failed"][0]["id"], strong);
    assert_eq!(ignored["failed"][0]["error"]["code"], "conflict");
    let page = client
        .call(
            "list_found_albums",
            json!({"media_library_id": library, "state": "ignored"}),
        )
        .await;
    assert_eq!(ids(&page["found_albums"]), [weak], "{page}");
    let back = client
        .call("unignore_found_albums", json!({"ids": [weak]}))
        .await;
    assert_eq!(back["unignored"][0]["state"], "pending", "{back}");
    assert_eq!(back["failed"], json!([]));

    let libraries = client.call("list_media_libraries", json!({})).await;
    assert_eq!(
        libraries["media_libraries"][0]["holdings"], 1,
        "{libraries}"
    );
    assert_eq!(libraries["media_libraries"][0]["found_albums_waiting"], 2);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn found_albums_are_matched_again(pool: PgPool) {
    let library = library(&pool).await;
    let release = release(&pool).await;
    let one = found_album(
        &pool,
        library,
        "Ghost Notes",
        Some(suggestion(release, "weak")),
    )
    .await;
    found_album(&pool, library, "Other", Some(suggestion(release, "weak"))).await;
    let server = Server::start(support::state(pool.clone())).await;
    let alex = user(&server.state, "alex", true).await;
    let client = server
        .client(&token(&server.state, &alex, "agent", MCP).await)
        .await;

    let matching = client
        .call(
            "match_found_albums",
            json!({"media_library_id": library, "ids": [one]}),
        )
        .await;
    assert_eq!(matching["matching"], 1, "{matching}");
    let refused = client
        .call_error(
            "match_found_albums",
            json!({"media_library_id": library, "ids": [one, 1_000_000]}),
        )
        .await;
    assert_eq!(refused["code"], "not_found", "{refused}");
    let matching = client
        .call("match_found_albums", json!({"media_library_id": library}))
        .await;
    assert_eq!(matching["matching"], 2, "{matching}");
}
