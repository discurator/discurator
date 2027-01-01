//! The MCP tools for Link searches and Suggested links (#701): who is
//! offered them, starting and following a search, and listing, linking,
//! undoing and dismissing, against Suggested links written by hand.

use crate::support;

use discurator_server::auth;
use serde_json::{Value, json};
use sqlx::PgPool;
use support::mcp::{MCP, Server, token, user};

const CHANGING: [&str; 3] = [
    "start_link_search",
    "link_suggested",
    "dismiss_suggested_link",
];
const READING: [&str; 2] = ["get_link_search", "list_suggested_links"];

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_read_only_token_may_read_them_but_not_change_anything(pool: PgPool) {
    let server = Server::start(support::state(pool)).await;
    let kim = user(&server.state, "kim", false).await;
    let reader = discurator_server::personal_tokens::Scopes {
        read_only: true,
        ..MCP
    };
    let readers = server
        .client(&token(&server.state, &kim, "reader", reader).await)
        .await;
    let offered = readers.tool_names().await;
    for tool in READING {
        assert!(offered.contains(&tool.to_owned()), "{tool}");
    }
    for tool in CHANGING {
        assert!(!offered.contains(&tool.to_owned()), "{tool}");
        let refused = readers.call_error(tool, json!({"id": 1})).await;
        assert_eq!(refused["code"], "forbidden", "{tool}");
        assert_eq!(refused["message"], auth::READ_ONLY, "{tool}");
    }
}

/// A Release on MusicBrainz, and its Suggested link for Discogs with one
/// Strong candidate, its document kept; the Release's and link's ids.
async fn suggested(pool: &PgPool) -> (i64, i64) {
    let artist: discurator_server::artists::ArtistInput =
        serde_json::from_value(json!({"name": {"original": "Kai Lindqvist Trio"}})).unwrap();
    let artist = discurator_server::artists::create(pool, &artist)
        .await
        .unwrap();
    let input: discurator_server::releases::ReleaseInput = serde_json::from_value(json!({
        "title": {"original": "Ghost Notes"},
        "artist_credit": {"entries": [{"artist_id": artist.id}]},
        "musicbrainz_id": "6a9a4f3e-0000-4000-8000-00000000000a",
    }))
    .unwrap();
    let release = discurator_server::releases::create(pool, &input)
        .await
        .unwrap()
        .id;
    let candidate = json!([{
        "external_id": "9001", "url": "https://www.discogs.com/release/9001",
        "title": "Ghost Notes", "artist_credit": "Kai Lindqvist Trio", "formats": ["CD"],
        "medium_count": 1, "track_count": 2, "strength": "strong",
        "why": "MusicBrainz links this release and the Release's to each other",
    }]);
    let documents = json!({"9001": {"raw": {"id": 9001, "title": "Ghost Notes"}, "related": []}});
    let link: i64 = sqlx::query_scalar(
        "INSERT INTO suggested_links (kind, release_id, source, candidates, documents, best)
         VALUES ('release', $1, 'discogs', $2, $3, 'strong') RETURNING id",
    )
    .bind(release)
    .bind(candidate)
    .bind(documents)
    .fetch_one(pool)
    .await
    .unwrap();
    (release, link)
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn suggested_links_are_listed_linked_undone_and_dismissed(pool: PgPool) {
    let (release, link) = suggested(&pool).await;
    let server = Server::start(support::state(pool.clone())).await;
    let kim = user(&server.state, "kim", false).await;
    let client = server
        .client(&token(&server.state, &kim, "agent", MCP).await)
        .await;

    let page = client.call("list_suggested_links", json!({})).await;
    assert_eq!(page["total"], 1, "{page}");
    assert_eq!(page["strong_preselected"], 1);
    let listed = &page["suggested_links"][0];
    assert_eq!(listed["id"], link);
    assert_eq!(listed["looking_in"], "discogs");
    assert_eq!(listed["release"]["id"], release);
    assert_eq!(listed["preselected"], "9001");
    assert_eq!(listed["candidates"][0]["strength"], "strong");
    assert_eq!(listed["candidates"][0]["credit"], "Kai Lindqvist Trio");
    assert!(
        listed["url"]
            .as_str()
            .unwrap()
            .ends_with(&format!("/suggested-links?link={link}"))
    );

    let done = client.call("link_suggested", json!({"strong": true})).await;
    assert_eq!(done["linked"][0]["id"], release, "{done}");
    assert_eq!(done["linked"][0]["external_id"], "9001");
    let discogs: Option<i64> = sqlx::query_scalar("SELECT discogs_id FROM releases WHERE id = $1")
        .bind(release)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(discogs, Some(9001));
    assert_eq!(
        client.call("list_suggested_links", json!({})).await["total"],
        0
    );

    // Undone with the history's tool.
    let change_set = done["change_set_id"].as_i64().unwrap();
    client
        .call(
            "undo_change_set",
            json!({"change_set_id": change_set, "confirm": true}),
        )
        .await;
    let discogs: Option<i64> = sqlx::query_scalar("SELECT discogs_id FROM releases WHERE id = $1")
        .bind(release)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(discogs, None);

    // Its Suggested link is back in the queue as it was (#753): dismissed,
    // and back again.
    let page = client.call("list_suggested_links", json!({})).await;
    assert_eq!(page["total"], 1, "{page}");
    assert_eq!(page["suggested_links"][0]["id"], link);
    assert_eq!(page["suggested_links"][0]["preselected"], "9001");
    let other = link;
    let dismissed = client
        .call("dismiss_suggested_link", json!({"id": other}))
        .await;
    assert_eq!(dismissed["suggested_link"]["dismissed"], true);
    assert_eq!(
        client.call("list_suggested_links", json!({})).await["total"],
        0
    );
    assert_eq!(
        client
            .call("list_suggested_links", json!({"dismissed": true}))
            .await["total"],
        1
    );
    client
        .call(
            "dismiss_suggested_link",
            json!({"id": other, "dismissed": false}),
        )
        .await;
    assert_eq!(
        client.call("list_suggested_links", json!({})).await["total"],
        1
    );
    let refused = client
        .call_error("link_suggested", json!({"id": other, "strong": true}))
        .await;
    assert_eq!(refused["code"], "bad_request");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_link_search_is_started_and_followed(pool: PgPool) {
    let server = Server::start(support::state(pool)).await;
    let kim = user(&server.state, "kim", false).await;
    let client = server
        .client(&token(&server.state, &kim, "agent", MCP).await)
        .await;
    assert!(client.call("get_link_search", json!({})).await["search"].is_null());
    let refused = client.call_error("start_link_search", json!({})).await;
    assert_eq!(refused["code"], "bad_request");
    // Nothing to search: it starts and finishes at once, asking nothing.
    let started = client
        .call(
            "start_link_search",
            json!({"releases": {"filter": {"has_discogs": true, "limit": 5}}, "source": "musicbrainz"}),
        )
        .await;
    assert_eq!(started["search"]["total"], 0, "{started}");
    assert!(
        started["url"]
            .as_str()
            .unwrap()
            .ends_with("/suggested-links")
    );
    let mut search: Value = Value::Null;
    for _ in 0..200 {
        search = client.call("get_link_search", json!({})).await["search"].clone();
        if search["state"] != "running" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(search["state"], "finished", "{search}");
    assert_eq!(search["started_by"], "User kim");
}
