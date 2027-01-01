//! The MCP server's tools for searching and reading (#462), on the seeded
//! household (`fixtures/seed.sql`) and the recorded MusicBrainz and Discogs
//! answers.

use crate::support;

use discurator_server::{personal_tokens::Scopes, secret_key::SecretKey};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{
    fake_discogs::{self, FakeDiscogs},
    fake_musicbrainz::FakeMusicBrainz,
    mcp::{MCP, Server, token, user},
};

/// The tools that read the collection, which every token is offered.
const READ_TOOLS: [&str; 12] = [
    "search",
    "list_copies",
    "list_releases",
    "list_artists",
    "get_release",
    "get_copy",
    "get_artist",
    "list_collections",
    "list_locations",
    "search_musicbrainz",
    "search_discogs",
    "lookup_barcode",
];

/// The Administrator's.
const ADMIN_TOOLS: [&str; 3] = ["list_jobs", "get_job", "list_agents"];

async fn seed(pool: &PgPool) {
    sqlx::raw_sql(include_str!("fixtures/seed.sql"))
        .execute(pool)
        .await
        .unwrap();
}

/// A Read-only MCP token.
const READER: Scopes = Scopes {
    read_only: true,
    ..MCP
};

fn ids(list: &Value) -> Vec<i64> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|item| item["id"].as_i64().unwrap())
        .collect()
}

fn url_of(item: &Value) -> &str {
    item["url"].as_str().unwrap()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_read_tools_are_offered_to_read_only_tokens_and_the_admin_tools_to_admins(
    pool: PgPool,
) {
    let server = Server::start(support::state(pool)).await;
    let kim = user(&server.state, "kim", false).await;
    let alex = user(&server.state, "alex", true).await;
    let kims = server
        .client(&token(&server.state, &kim, "reader", READER).await)
        .await;
    let alexs = server
        .client(&token(&server.state, &alex, "admin", READER).await)
        .await;

    let offered = kims.tool_names().await;
    for tool in READ_TOOLS {
        assert!(offered.contains(&tool.to_owned()), "{tool} in {offered:?}");
    }
    for tool in ADMIN_TOOLS {
        assert!(!offered.contains(&tool.to_owned()), "{tool} in {offered:?}");
        // Called anyway, refused as the REST API refuses an Administrator's
        // route.
        let refused = kims.call_error(tool, json!({"id": 1})).await;
        assert_eq!(refused["code"], "forbidden", "{tool}");
    }
    let offered = alexs.tool_names().await;
    for tool in READ_TOOLS.iter().chain(&ADMIN_TOOLS) {
        assert!(offered.contains(&tool.to_string()), "{tool} in {offered:?}");
    }
    // Every one says it only reads.
    for tool in kims.service.list_all_tools().await.unwrap() {
        let hints = tool.annotations.unwrap();
        assert_eq!(hints.read_only_hint, Some(true), "{}", tool.name);
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_collection_is_searched_listed_and_read(pool: PgPool) {
    seed(&pool).await;
    let server = Server::start(support::state(pool.clone())).await;
    let kim = user(&server.state, "kim", false).await;
    let client = server
        .client(&token(&server.state, &kim, "reader", READER).await)
        .await;

    // `search`: a few of each kind, found by a title the seed has.
    let title: String = sqlx::query_scalar(
        "SELECT t.original FROM releases r JOIN texts t ON t.id = r.title_id ORDER BY r.id LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let found = client.call("search", json!({"q": title})).await;
    let first = &found["releases"]["first"][0];
    assert_eq!(first["title"], title.as_str(), "{found}");
    assert!(url_of(first).starts_with("http://localhost/releases/"));
    assert!(found["releases"]["found"].as_i64().unwrap() >= 1);
    assert!(found["copies"]["first"].is_array());
    assert!(found["artists"]["first"].is_array());
    let empty = client.call_error("search", json!({"q": "  "})).await;
    assert_eq!(empty["code"], "bad_request");

    // `list_copies`: 50 a page, then `next`, filtered like Browse.
    let page = client.call("list_copies", json!({})).await;
    let total = page["total"].as_i64().unwrap();
    assert!(total >= 3000, "{total}");
    assert_eq!(page["copies"].as_array().unwrap().len(), 50);
    assert_eq!(page["next"], 50);
    let second = client.call("list_copies", json!({"offset": 50})).await;
    assert_eq!(second["next"], 100);
    assert!(
        ids(&page["copies"])
            .iter()
            .all(|id| !ids(&second["copies"]).contains(id))
    );
    let copy = &page["copies"][0];
    assert!(url_of(copy).starts_with("http://localhost/copies/"));
    assert!(copy["release"]["title"].is_string());

    let collections = client.call("list_collections", json!({})).await;
    let collection = &collections["collections"][0];
    assert!(url_of(collection).starts_with("http://localhost/collections/"));
    assert!(collection["owner"].is_string());
    let in_one = client
        .call("list_copies", json!({"collection_id": [collection["id"]]}))
        .await;
    assert_eq!(in_one["total"], collection["copies"]);
    let unripped = client
        .call(
            "list_copies",
            json!({"rip_state": ["not_ripped"], "sort": "title"}),
        )
        .await;
    assert!(
        unripped["copies"]
            .as_array()
            .unwrap()
            .iter()
            .all(|copy| copy["rip_state"] == "not_ripped")
    );
    let bad = client
        .call_error("list_copies", json!({"sort": "colour"}))
        .await;
    assert_eq!(bad["code"], "bad_request");

    // `list_locations`: a tree, with counts.
    let locations = client.call("list_locations", json!({})).await;
    let top = &locations["locations"][0];
    assert!(top["children"].is_array(), "{top}");
    assert!(top["copies_inside"].as_i64().unwrap() >= top["copies"].as_i64().unwrap());
    assert!(url_of(top).starts_with("http://localhost/locations?location="));
    let shelf = &top["children"][0];
    let on_shelf = client
        .call(
            "list_copies",
            json!({"location_id": [shelf["id"]], "sub_locations": true}),
        )
        .await;
    assert_eq!(on_shelf["total"], shelf["copies_inside"]);

    // `get_copy`: its Release, Collection, Location and Discs.
    let id = on_shelf["copies"][0]["id"].clone();
    let one = client.call("get_copy", json!({"id": id})).await;
    assert_eq!(one["id"], id);
    assert!(one["collection"]["name"].is_string());
    assert!(
        one["location"]["path"].as_str().unwrap().contains('›'),
        "{one}"
    );
    assert!(!one["discs"].as_array().unwrap().is_empty());
    assert!(one["revision"].is_number());

    // `get_release`: its Media and Tracks, credits and Copies.
    let release_id = one["release"]["id"].clone();
    let release = client.call("get_release", json!({"id": release_id})).await;
    let tracks = release["media"][0]["tracks"].as_array().unwrap();
    assert!(!tracks.is_empty(), "{release}");
    assert!(tracks[0]["title"].is_string());
    let credited = &release["artist_credit"]["artists"][0];
    assert!(url_of(credited).starts_with("http://localhost/artists/"));
    assert!(ids(&release["copies"]).contains(&id.as_i64().unwrap()));
    let missing = client
        .call_error("get_release", json!({"id": 999_999}))
        .await;
    assert_eq!(missing["code"], "not_found");
    assert_eq!(missing["status"], 404);

    // `list_releases`, with each one's Copies counted.
    let releases = client
        .call("list_releases", json!({"artist_id": [credited["id"]]}))
        .await;
    assert!(releases["total"].as_i64().unwrap() >= 1);
    assert!(releases["releases"][0]["copies"].is_number(), "{releases}");

    // `get_artist`, with its Releases, and `list_artists` with counts.
    let artist = client
        .call("get_artist", json!({"id": credited["id"]}))
        .await;
    assert_eq!(artist["name"], credited["name"]);
    assert!(artist["names"]["original"].is_string());
    assert_eq!(artist["releases"]["total"], releases["total"]);
    let artists = client
        .call("list_artists", json!({"sort": "releases", "order": "desc"}))
        .await;
    assert_eq!(artists["artists"].as_array().unwrap().len(), 50);
    assert!(artists["artists"][0]["releases"].as_i64().unwrap() >= 1);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn musicbrainz_and_discogs_are_searched_and_a_barcode_looked_up(pool: PgPool) {
    let musicbrainz = FakeMusicBrainz::start().await;
    let discogs = FakeDiscogs::start().await;
    let mut state = support::state(pool);
    state.musicbrainz = musicbrainz.client();
    state.discogs = discogs.client();
    state.secret_key = Some(SecretKey::generate());
    let server = Server::start(state).await;
    let kim = user(&server.state, "kim", false).await;
    set_raw(&server).await;
    let both = server
        .client(&token(&server.state, &kim, "both", support::mcp::BOTH).await)
        .await;
    // A Collection linked to Discogs, through the REST API.
    let made = both
        .call(
            "api_request",
            json!({"method": "POST", "path": "/api/collections", "body": {"name": "Shelf"}}),
        )
        .await;
    let collection = made["body"]["id"].as_i64().unwrap();
    let linked = both
        .call(
            "api_request",
            json!({
                "method": "PUT",
                "path": format!("/api/collections/{collection}/discogs"),
                "body": {"token": fake_discogs::TOKEN},
            }),
        )
        .await;
    assert_eq!(linked["status"], 200, "{linked}");
    let client = server
        .client(&token(&server.state, &kim, "reader", READER).await)
        .await;

    let found = client
        .call("search_musicbrainz", json!({"barcode": "5099902894423"}))
        .await;
    let first = &found["releases"][0];
    assert!(first["musicbrainz_id"].is_string(), "{found}");
    assert!(
        first["musicbrainz_url"]
            .as_str()
            .unwrap()
            .starts_with("https://musicbrainz.org/release/")
    );
    assert!(found["total"].as_i64().unwrap() >= 1);

    let found = client
        .call(
            "search_discogs",
            json!({"barcode": "4988006782730", "collection_id": collection}),
        )
        .await;
    let first = &found["releases"][0];
    assert!(first["discogs_id"].is_number(), "{found}");
    assert!(first["title"].is_string());

    let looked_up = client
        .call(
            "lookup_barcode",
            json!({"barcode": "5099-9028 94423", "collection_id": collection}),
        )
        .await;
    assert_eq!(looked_up["barcode"], "5099902894423", "{looked_up}");
    assert_eq!(looked_up["in_discurator"], json!([]));
    assert!(
        looked_up["musicbrainz"]["candidates"].is_array(),
        "{looked_up}"
    );
    assert!(looked_up["discogs"]["candidates"].is_array(), "{looked_up}");
    let bad = client
        .call_error(
            "lookup_barcode",
            json!({"barcode": "not one", "collection_id": collection}),
        )
        .await;
    assert_eq!(bad["code"], "bad_request");
}

async fn set_raw(server: &Server) {
    support::mcp::set(
        &server.state,
        discurator_server::settings::ServerSettings {
            mcp_enabled: true,
            mcp_raw_api: true,
        },
    )
    .await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_admin_sees_jobs_and_agents(pool: PgPool) {
    let server = Server::start(support::state(pool.clone())).await;
    let alex = user(&server.state, "alex", true).await;
    let client = server
        .client(&token(&server.state, &alex, "admin", READER).await)
        .await;

    let (agent, _) = discurator_server::agents::create(
        &pool,
        discurator_server::agents::NewAgent {
            name: "ripper".to_owned(),
            can_rip: true,
            can_host_media_libraries: false,
        },
    )
    .await
    .unwrap();
    let agents = client.call("list_agents", json!({})).await;
    let listed = &agents["agents"][0];
    assert_eq!(listed["id"], agent.id);
    assert_eq!(listed["name"], "ripper");
    assert_eq!(listed["online"], false);
    assert_eq!(listed["drives"], json!([]));
    assert_eq!(
        url_of(listed),
        format!("http://localhost/settings/agents?agent={}", agent.id)
    );

    let jobs = client
        .call("list_jobs", json!({"state": ["running"]}))
        .await;
    assert_eq!(jobs["jobs"], json!([]));
    assert_eq!(jobs["total"], 0);
    assert_eq!(jobs["next"], Value::Null);
    // A job, by hand: one planned on the Agent, with a line in its log.
    let job_id: i64 = sqlx::query_scalar(
        "INSERT INTO jobs (kind, agent_id, operations, operation_count) \
         VALUES ('manual', $1, '[]', 0) RETURNING id",
    )
    .bind(agent.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO job_log (job_id, message, level) VALUES ($1, 'planned by hand', 'info')",
    )
    .bind(job_id)
    .execute(&pool)
    .await
    .unwrap();
    let jobs = client
        .call("list_jobs", json!({"agent_id": agent.id}))
        .await;
    assert_eq!(ids(&jobs["jobs"]), [job_id]);
    assert_eq!(jobs["jobs"][0]["state"], "planned");
    assert_eq!(
        url_of(&jobs["jobs"][0]),
        format!("http://localhost/jobs?job={job_id}")
    );
    let job = client.call("get_job", json!({"id": job_id})).await;
    assert_eq!(job["kind"], "manual");
    assert_eq!(job["log"][0]["message"], "planned by hand", "{job}");
    assert_eq!(job["log_count"], 1);
    let missing = client
        .call_error("get_job", json!({"id": job_id + 1}))
        .await;
    assert_eq!(missing["code"], "not_found");
}
