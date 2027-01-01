//! The MCP server's tools for changing the collection (#463), on a seeded
//! household: partial edits, strict revisions, who may use them, and each
//! tool once.
//!
//! The household is the seed's first 300 Releases, not its 3,000: each
//! change a tool makes goes through the REST API, which the history check
//! snapshots before and after (`history::check`), and on 3,000 Releases
//! each snapshot took about a second, enough for a busy CI runner to time
//! these tests out (#970). `mcp_read.rs`, which only reads, keeps them all.

use crate::support;

use discurator_server::{auth, personal_tokens::Scopes, settings::ServerSettings};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{
    fake_musicbrainz::FakeMusicBrainz,
    mcp::{BOTH, Client, MCP, Server, set, token, user},
};

const CHANGE_TOOLS: [&str; 11] = [
    "fill_in_pull",
    "add_copy",
    "update_copy",
    "move_copies",
    "delete_copy",
    "update_release",
    "pull_release",
    "update_artist",
    "merge_artists",
    "create_location",
    "update_location",
];

/// The seed's first 300 Releases, with their Artists, Copies and
/// Locations, in one connection's session.
async fn seed(pool: &PgPool) {
    let seed = format!(
        "SET seed.releases = 300;\n{}\nRESET seed.releases;",
        include_str!("fixtures/seed.sql")
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(seed))
        .execute(pool)
        .await
        .unwrap();
}

async fn one(pool: &PgPool, sql: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_owned()))
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The seed, a server on it, and an MCP client of Kim's with `scopes`.
async fn setup(pool: &PgPool, scopes: Scopes) -> (Server, Client) {
    seed(pool).await;
    let server = Server::start(support::state(pool.clone())).await;
    let kim = user(&server.state, "kim", false).await;
    let client = server
        .client(&token(&server.state, &kim, "agent", scopes).await)
        .await;
    (server, client)
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn read_only_tokens_arent_offered_the_change_tools_and_are_refused_them(pool: PgPool) {
    let server = Server::start(support::state(pool)).await;
    let kim = user(&server.state, "kim", false).await;
    let reader = Scopes {
        read_only: true,
        ..MCP
    };
    let readers = server
        .client(&token(&server.state, &kim, "reader", reader).await)
        .await;
    let writers = server
        .client(&token(&server.state, &kim, "writer", MCP).await)
        .await;
    let offered = readers.tool_names().await;
    for tool in CHANGE_TOOLS {
        assert!(!offered.contains(&tool.to_owned()), "{tool}");
        let refused = readers
            .call_error(tool, json!({"id": 1, "name": "x"}))
            .await;
        assert_eq!(refused["code"], "forbidden", "{tool}");
        assert_eq!(refused["message"], auth::READ_ONLY, "{tool}");
    }
    let offered = writers.service.list_all_tools().await.unwrap();
    for name in CHANGE_TOOLS {
        let tool = offered.iter().find(|tool| tool.name == name).unwrap();
        let hints = tool.annotations.as_ref().unwrap();
        assert_eq!(hints.read_only_hint, Some(false), "{name}");
        let destructive = matches!(name, "delete_copy" | "merge_artists");
        assert_eq!(hints.destructive_hint, Some(destructive), "{name}");
        // The History undoes a Merge and a deletion (#1219).
        let description = tool.description.as_deref().unwrap();
        assert!(!description.contains("can't be undone"), "{name}");
        if name.starts_with("update_") {
            assert_eq!(hints.idempotent_hint, Some(true), "{name}");
        }
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_copy_is_changed_in_part_and_a_stale_revision_is_a_conflict(pool: PgPool) {
    let (_server, client) = setup(&pool, MCP).await;
    let id = one(
        &pool,
        "SELECT id FROM copies WHERE location_id IS NOT NULL ORDER BY id LIMIT 1",
    )
    .await;
    let before = client.call("get_copy", json!({"id": id})).await;

    // Only the notes change.
    let saved = client
        .call(
            "update_copy",
            json!({"id": id, "notes": "Signed by the band"}),
        )
        .await;
    assert_eq!(saved["notes"], "Signed by the band");
    assert_eq!(saved["url"], format!("http://localhost/copies/{id}"));
    let after = client.call("get_copy", json!({"id": id})).await;
    for kept in [
        "location_id",
        "media_condition",
        "sleeve_condition",
        "collection_id",
        "discs",
    ] {
        assert_eq!(after[kept], before[kept], "{kept}");
    }
    let revision = after["revision"].as_i64().unwrap();
    assert_eq!(revision, before["revision"].as_i64().unwrap() + 1);

    // Missing parts (#864): what its Release comes with.
    let release = one(
        &pool,
        &format!("SELECT release_id FROM copies WHERE id = {id}"),
    )
    .await;
    sqlx::query("UPDATE releases SET comes_with = '{obi}' WHERE id = $1")
        .bind(release)
        .execute(&pool)
        .await
        .unwrap();
    client
        .call("update_copy", json!({"id": id, "missing_parts": ["obi"]}))
        .await;
    let missing: Vec<String> =
        sqlx::query_scalar("SELECT missing_parts::text[] FROM copies WHERE id = $1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(missing, ["obi"]);

    // A Disc's Pressing details (#865, #871), by its position; the others
    // keep theirs.
    client
        .call(
            "update_copy",
            json!({"id": id, "pressing_details": [
                {"position": 1, "matrix": "EX-1 A1\nIFPI L123", "mould_sid": "IFPI 1234"},
            ]}),
        )
        .await;
    client
        .call(
            "update_copy",
            json!({"id": id, "pressing_details": [{"position": 1, "mould_sid": null}]}),
        )
        .await;
    let pressing: (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT d.matrix, d.mould_sid FROM discs d JOIN media m ON m.id = d.medium_id \
         WHERE d.copy_id = $1 AND m.position = 1",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(pressing, (Some("EX-1 A1\nIFPI L123".to_owned()), None));
    let nowhere = client
        .call_error(
            "update_copy",
            json!({"id": id, "pressing_details": [{"position": 99, "matrix": "X"}]}),
        )
        .await;
    assert!(
        nowhere["message"]
            .as_str()
            .unwrap_or_default()
            .contains("99"),
        "{nowhere}"
    );
    let after = client.call("get_copy", json!({"id": id})).await;
    let revision = after["revision"].as_i64().unwrap();

    // Someone else saves; a strict save on the old revision is a conflict,
    // with the revision now, and changes nothing.
    client
        .call("update_copy", json!({"id": id, "sleeve_type": "Digipak"}))
        .await;
    let conflict = client
        .call_error(
            "update_copy",
            json!({"id": id, "revision": revision, "notes": "Mine"}),
        )
        .await;
    assert_eq!(conflict["code"], "precondition_failed");
    assert_eq!(conflict["details"]["current_revision"], revision + 1);
    let now = client.call("get_copy", json!({"id": id})).await;
    assert_eq!(now["notes"], "Signed by the band");
    assert_eq!(now["sleeve_type"], "Digipak");

    // Strict on the current revision saves; null clears a field.
    let saved = client
        .call(
            "update_copy",
            json!({"id": id, "revision": revision + 1, "location_id": null, "media_condition": "VG+"}),
        )
        .await;
    assert!(saved.get("location_id").is_none(), "{saved}");
    let now = client.call("get_copy", json!({"id": id})).await;
    assert!(
        now["discs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|disc| disc["media_condition"] == "VG+")
    );
    assert_eq!(now["notes"], "Signed by the band");

    let bad = client
        .call_error("update_copy", json!({"id": id, "media_condition": "Shiny"}))
        .await;
    assert_eq!(bad["code"], "bad_request");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn copies_are_added_moved_and_deleted(pool: PgPool) {
    let (_server, client) = setup(&pool, MCP).await;
    let collection = one(&pool, "SELECT id FROM collections ORDER BY id LIMIT 1").await;
    let release = one(&pool, "SELECT id FROM releases ORDER BY id LIMIT 1").await;

    // By Release id, with its Discs graded.
    let added = client
        .call(
            "add_copy",
            json!({"collection_id": collection, "release_id": release, "media_condition": "NM", "notes": "Second copy"}),
        )
        .await;
    let id = added["id"].as_i64().unwrap();
    assert_eq!(added["release"]["id"], release);
    assert_eq!(added["release_created"], false);
    assert_eq!(added["notes"], "Second copy");
    assert_eq!(added["media_condition"], "NM");

    // Missing an obi its Release comes with (#945).
    sqlx::query("UPDATE releases SET comes_with = '{obi}' WHERE id = $1")
        .bind(release)
        .execute(&pool)
        .await
        .unwrap();
    let without_obi = client
        .call(
            "add_copy",
            json!({"collection_id": collection, "release_id": release, "missing_parts": ["obi"]}),
        )
        .await;
    let missing: Vec<String> =
        sqlx::query_scalar("SELECT missing_parts::text[] FROM copies WHERE id = $1")
            .bind(without_obi["id"].as_i64().unwrap())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(missing, ["obi"]);
    let refused = client
        .call_error(
            "add_copy",
            json!({"collection_id": collection, "release_id": release, "missing_parts": ["slipcase"]}),
        )
        .await;
    assert_eq!(refused["code"], "bad_request");

    // By a barcode only one Release has.
    let barcode: String = sqlx::query_scalar(
        "SELECT barcode FROM releases WHERE barcode IS NOT NULL GROUP BY barcode \
         HAVING count(*) = 1 ORDER BY barcode LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let by_barcode = client
        .call(
            "add_copy",
            json!({"collection_id": collection, "barcode": barcode}),
        )
        .await;
    let with_barcode: i64 = sqlx::query_scalar("SELECT id FROM releases WHERE barcode = $1")
        .bind(&barcode)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(by_barcode["release"]["id"], with_barcode);
    // One no Release has: nothing is added, and it says why.
    let none = client
        .call_error(
            "add_copy",
            json!({"collection_id": collection, "barcode": "0000000000000"}),
        )
        .await;
    assert_eq!(none["code"], "conflict");
    assert_eq!(none["details"]["candidates"], json!([]));
    let both = client
        .call_error(
            "add_copy",
            json!({"collection_id": collection, "release_id": release, "barcode": barcode}),
        )
        .await;
    assert_eq!(both["code"], "bad_request");

    // Moved, with another, to one Location; one that doesn't exist fails
    // on its own.
    let shelf = one(
        &pool,
        "SELECT id FROM locations WHERE parent_id IS NOT NULL ORDER BY id LIMIT 1",
    )
    .await;
    let other = by_barcode["id"].as_i64().unwrap();
    let moved = client
        .call(
            "move_copies",
            json!({"copy_ids": [id, other, 999_999], "location_id": shelf}),
        )
        .await;
    assert_eq!(moved["moved"].as_array().unwrap().len(), 2, "{moved}");
    assert!(
        moved["moved"]
            .as_array()
            .unwrap()
            .iter()
            .all(|copy| copy["location_id"] == shelf)
    );
    assert_eq!(moved["failed"][0]["id"], 999_999);
    assert_eq!(moved["failed"][0]["error"]["code"], "not_found");

    // Deleted.
    assert_eq!(
        client.call("delete_copy", json!({"id": id})).await["deleted"],
        id
    );
    let gone = client.call_error("get_copy", json!({"id": id})).await;
    assert_eq!(gone["code"], "not_found");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_release_is_changed_in_part(pool: PgPool) {
    let (_server, client) = setup(&pool, MCP).await;
    let id = one(
        &pool,
        "SELECT r.id FROM releases r JOIN media m ON m.release_id = r.id \
         GROUP BY r.id HAVING count(*) > 1 ORDER BY r.id LIMIT 1",
    )
    .await;
    let before = client.call("get_release", json!({"id": id})).await;
    let saved = client
        .call(
            "update_release",
            json!({"id": id, "label": "Another Label", "genre": null}),
        )
        .await;
    assert_eq!(saved["label"], "Another Label");
    assert!(saved.get("genre").is_none());
    let after = client.call("get_release", json!({"id": id})).await;
    // The tracklist, title and credit are as they were, Media and Tracks
    // kept by their ids.
    for kept in [
        "title",
        "media",
        "artist_credit",
        "catalogue_number",
        "barcode",
        "date",
        "copies",
    ] {
        assert_eq!(after[kept], before[kept], "{kept}");
    }
    let stale = client
        .call_error(
            "update_release",
            json!({"id": id, "revision": before["revision"], "label": "Mine"}),
        )
        .await;
    assert_eq!(stale["code"], "precondition_failed");
    assert_eq!(stale["details"]["current_revision"], after["revision"]);

    let retitled = client
        .call("update_release", json!({"id": id, "title": "A New Title"}))
        .await;
    assert_eq!(retitled["title"], "A New Title");

    // Every label and genre, and 1.6's fields (#871).
    let saved = client
        .call(
            "update_release",
            json!({
                "id": id,
                "labels": [
                    {"label": "Main Label", "catalogue_number": "ML-1"},
                    {"catalogue_number": "ML-2"},
                ],
                "genres": ["Rock", "Pop"],
                "packaging": "digipak",
                "comes_with": ["obi"],
                "status": "official",
                "original_date": "1999-03",
            }),
        )
        .await;
    assert_eq!(saved["label"], "Main Label");
    assert_eq!(saved["labels"][1]["catalogue_number"], "ML-2");
    assert_eq!(saved["genres"], json!(["Rock", "Pop"]));
    let got = client.call("get_release", json!({"id": id})).await;
    for (field, value) in [
        ("packaging", json!("digipak")),
        ("comes_with", json!(["obi"])),
        ("status", json!("official")),
        ("original_date", json!("1999-03")),
        ("genre", json!("Rock")),
    ] {
        assert_eq!(got[field], value, "{field}");
    }
    assert_eq!(got["media"], after["media"]);
    // The single field changes the first entry and keeps the rest.
    let relabelled = client
        .call(
            "update_release",
            json!({"id": id, "label": "Renamed", "packaging": null}),
        )
        .await;
    assert_eq!(relabelled["labels"][0]["label"], "Renamed");
    assert_eq!(relabelled["labels"][1]["catalogue_number"], "ML-2");
    assert!(relabelled.get("packaging").is_none(), "{relabelled}");
    assert_eq!(relabelled["status"], "official");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_release_is_pulled_from_its_source(pool: PgPool) {
    let musicbrainz = FakeMusicBrainz::start().await;
    let mut state = support::state(pool.clone());
    state.musicbrainz = musicbrainz.client();
    let server = Server::start(state).await;
    set(
        &server.state,
        ServerSettings {
            mcp_enabled: true,
            mcp_raw_api: true,
        },
    )
    .await;
    let kim = user(&server.state, "kim", false).await;
    let client = server
        .client(&token(&server.state, &kim, "agent", BOTH).await)
        .await;
    let imported = client
        .call(
            "api_request",
            json!({
                "method": "POST",
                "path": "/api/releases/import",
                "body": {"source": "musicbrainz", "external_id": "d4611812-e7cd-42bf-885a-b1cea9fd52bc"},
            }),
        )
        .await;
    assert_eq!(imported["status"], 201, "{imported}");
    let id = imported["body"]["release"]["id"].as_i64().unwrap();
    let title = imported["body"]["release"]["title"]["original"].clone();
    client
        .call(
            "update_release",
            json!({"id": id, "title": "Mistyped", "label": "Mistyped"}),
        )
        .await;

    let pulled = client
        .call(
            "pull_release",
            json!({"id": id, "source": "musicbrainz", "fields": ["title"]}),
        )
        .await;
    assert_eq!(pulled["url"], format!("http://localhost/releases/{id}"));
    let differs = pulled["still_different"].as_array().unwrap();
    assert!(differs.contains(&json!("label")), "{pulled}");
    assert!(!differs.contains(&json!("title")), "{pulled}");
    let after = client.call("get_release", json!({"id": id})).await;
    assert_eq!(after["title"], title);
    assert_eq!(after["label"], "Mistyped");

    let unlinked = client
        .call_error("pull_release", json!({"id": id, "source": "discogs"}))
        .await;
    assert!(unlinked["status"].is_number(), "{unlinked}");

    // Per field, from both sources at once, and a list combined (#871).
    client
        .call(
            "update_release",
            json!({"id": id, "labels": [{"label": "Mine"}]}),
        )
        .await;
    let pulled = client
        .call(
            "pull_release",
            json!({"id": id, "picks": {"title": "musicbrainz", "labels": "combine"}}),
        )
        .await;
    assert_eq!(pulled["url"], format!("http://localhost/releases/{id}"));
    let after = client.call("get_release", json!({"id": id})).await;
    assert_eq!(after["labels"][0]["label"], "Mine");
    assert_eq!(after["labels"][1]["label"], "CBS", "{after}");
    let both = client
        .call_error(
            "pull_release",
            json!({"id": id, "source": "musicbrainz", "picks": {"title": "musicbrainz"}}),
        )
        .await;
    assert!(
        both["status"].is_number() || both["code"].is_string(),
        "{both}"
    );
}

/// A Fill-in pull (#869) through the tools (#871): previewed, started,
/// followed to its result, and carried on only once stopped.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_fill_in_pull_is_previewed_run_and_followed(pool: PgPool) {
    let (_server, client) = setup(&pool, MCP).await;
    let ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM releases ORDER BY id LIMIT 3")
        .fetch_all(&pool)
        .await
        .unwrap();
    let chosen = json!({
        "releases": {"ids": ids},
        "release_fields": {"packaging": "musicbrainz", "labels": "combine"},
    });
    let mut preview = chosen.clone();
    preview["preview"] = json!(true);
    let counts = client.call("fill_in_pull", preview).await;
    assert_eq!(counts["releases"], 3, "{counts}");
    assert_eq!(counts["fields"].as_array().unwrap().len(), 2, "{counts}");
    assert!(counts.get("running").is_none(), "{counts}");

    let started = client.call("fill_in_pull", chosen).await;
    assert_eq!(started["run"]["total"], 3, "{started}");
    let mut run = Value::Null;
    for _ in 0..500 {
        run = client.call("get_fill_in_pull", json!({})).await["run"].clone();
        if run["state"] != "running" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(run["state"], "finished", "{run}");
    assert_eq!(run["done"], 3);
    // The seed keeps no Snapshots, so nothing is filled, and each says why.
    assert_eq!(
        run["skipped"].as_i64().unwrap() + run["unchanged"].as_i64().unwrap(),
        3,
        "{run}"
    );
    assert!(run["field_results"].is_array(), "{run}");
    // A finished run has nothing to carry on.
    let refused = client
        .call_error("fill_in_pull", json!({"carry_on": true}))
        .await;
    assert_eq!(refused["code"], "conflict", "{refused}");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn artists_are_changed_in_part_and_merged(pool: PgPool) {
    let (_server, client) = setup(&pool, MCP).await;
    // Two Artists credited on a Release.
    let credited = "SELECT DISTINCT e.artist_id FROM artist_credit_entries e \
                    JOIN releases r ON r.artist_credit_id = e.credit_id ORDER BY 1 LIMIT 1";
    let id = one(&pool, credited).await;
    let into = one(&pool, &format!("{credited} OFFSET 1")).await;
    let before = client.call("get_artist", json!({"id": id})).await;
    let saved = client
        .call(
            "update_artist",
            json!({"id": id, "sort_name": "Zzz, Sorted"}),
        )
        .await;
    assert_eq!(saved["sort_name"], "Zzz, Sorted");
    let after = client.call("get_artist", json!({"id": id})).await;
    assert_eq!(after["names"], before["names"]);
    assert_eq!(after["musicbrainz_id"], before["musicbrainz_id"]);
    // Its details (#867, #871); a change of one keeps the others.
    let detailed = client
        .call(
            "update_artist",
            json!({"id": id, "artist_type": "group", "country": "JP", "begin_date": "1998"}),
        )
        .await;
    assert_eq!(detailed["artist_type"], "group");
    let detailed = client
        .call("update_artist", json!({"id": id, "country": null}))
        .await;
    assert_eq!(detailed["begin_date"], "1998");
    assert!(detailed.get("country").is_none(), "{detailed}");
    assert_eq!(
        client.call("get_artist", json!({"id": id})).await["artist_type"],
        "group"
    );

    let dry = client
        .call(
            "merge_artists",
            json!({"id": id, "into": into, "dry_run": true}),
        )
        .await;
    assert_eq!(dry["dry_run"], true, "{dry}");
    assert_eq!(dry["kept"]["id"], into);
    client.call("get_artist", json!({"id": id})).await;

    let merged = client
        .call(
            "merge_artists",
            json!({"id": id, "into": into, "musicbrainz_id": "kept", "discogs_id": "kept"}),
        )
        .await;
    assert_eq!(merged["merged"]["id"], id, "{merged}");
    assert!(merged["releases"].as_i64().unwrap() >= 1);
    let gone = client.call_error("get_artist", json!({"id": id})).await;
    assert_eq!(gone["code"], "not_found");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn locations_are_made_renamed_and_moved(pool: PgPool) {
    let (_server, client) = setup(&pool, MCP).await;
    let room = client
        .call("create_location", json!({"name": "Study"}))
        .await;
    let room_id = room["id"].as_i64().unwrap();
    assert!(
        room["url"]
            .as_str()
            .unwrap()
            .ends_with(&format!("?location={room_id}"))
    );
    let shelf = client
        .call(
            "create_location",
            json!({"name": "Shelf", "parent_id": room_id, "notes": "By the window"}),
        )
        .await;
    assert_eq!(shelf["path"], "Study › Shelf");
    let taken = client
        .call_error(
            "create_location",
            json!({"name": "shelf", "parent_id": room_id}),
        )
        .await;
    assert_eq!(taken["code"], "conflict");

    let renamed = client
        .call(
            "update_location",
            json!({"id": shelf["id"], "name": "Top shelf"}),
        )
        .await;
    assert_eq!(renamed["path"], "Study › Top shelf");
    assert_eq!(renamed["notes"], "By the window");
    let moved = client
        .call(
            "update_location",
            json!({"id": shelf["id"], "parent_id": null}),
        )
        .await;
    assert_eq!(moved["path"], "Top shelf");
    assert_eq!(moved["notes"], "By the window");
    let stale = client
        .call_error(
            "update_location",
            json!({"id": shelf["id"], "revision": shelf["revision"], "name": "Old"}),
        )
        .await;
    assert_eq!(stale["code"], "precondition_failed");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_user_is_refused_a_collection_they_may_only_see(pool: PgPool) {
    let server = Server::start(support::state(pool.clone())).await;
    set(
        &server.state,
        ServerSettings {
            mcp_enabled: true,
            mcp_raw_api: true,
        },
    )
    .await;
    let sam = user(&server.state, "sam", false).await;
    let kim = user(&server.state, "kim", false).await;
    let sams = server
        .client(&token(&server.state, &sam, "sam", BOTH).await)
        .await;
    let kims = server
        .client(&token(&server.state, &kim, "kim", MCP).await)
        .await;

    // Sam's Collection, which the household may only see, with a Copy.
    let made = sams
        .call(
            "api_request",
            json!({"method": "POST", "path": "/api/collections", "body": {"name": "Sam's CDs"}}),
        )
        .await;
    let collection = made["body"]["id"].as_i64().unwrap();
    let shared = sams
        .call(
            "api_request",
            json!({
                "method": "PUT",
                "path": format!("/api/collections/{collection}/sharing"),
                "body": {"household_access": "view"},
            }),
        )
        .await;
    assert_eq!(shared["status"], 200, "{shared}");
    let release = sams
        .call(
            "api_request",
            json!({
                "method": "POST",
                "path": "/api/releases",
                "body": {
                    "title": {"original": "Hand-made Album"},
                    "artist_credit": {"entries": [{"artist_id": made_artist(&sams).await}]},
                    "media": [{"position": 1, "tracks": [{"position": 1, "title": {"original": "One"}}]}],
                },
            }),
        )
        .await;
    assert_eq!(release["status"], 201, "{release}");
    let copy = sams
        .call(
            "add_copy",
            json!({"collection_id": collection, "release_id": release["body"]["id"]}),
        )
        .await;

    // Kim sees it, and may change none of it.
    let seen = kims.call("get_copy", json!({"id": copy["id"]})).await;
    assert_eq!(seen["collection"]["access"], "view");
    let refused = kims
        .call_error(
            "update_copy",
            json!({"id": copy["id"], "notes": "Mine now"}),
        )
        .await;
    assert_eq!(refused["code"], "forbidden", "{refused}");
    let refused = kims
        .call_error("delete_copy", json!({"id": copy["id"]}))
        .await;
    assert_eq!(refused["code"], "forbidden", "{refused}");
    let refused = kims
        .call_error(
            "add_copy",
            json!({"collection_id": collection, "release_id": release["body"]["id"]}),
        )
        .await;
    assert_eq!(refused["code"], "forbidden", "{refused}");
}

/// An Artist made through `api_request`, for a Release to credit.
async fn made_artist(client: &Client) -> Value {
    let made = client
        .call(
            "api_request",
            json!({"method": "POST", "path": "/api/artists", "body": {"name": {"original": "Hand-made Artist"}}}),
        )
        .await;
    assert_eq!(made["status"], 201, "{made}");
    made["body"]["id"].clone()
}
