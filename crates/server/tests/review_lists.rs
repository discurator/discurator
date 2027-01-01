//! What the lists of what waits for review find and how they sort (#1236):
//! Suggested links and a Media library's Found albums. The rows are written
//! straight into the database, since what is tested is only how they are
//! read.

use axum::http::StatusCode;
use discurator_server::connections::Heartbeat;
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::support::{Browser, Response, agent::Server};

#[track_caller]
fn status(response: Response, status: StatusCode) -> Value {
    assert_eq!(response.status, status, "{}", response.body);
    response.body
}

async fn artist(browser: &mut Browser, name: Value) -> i64 {
    let artist = status(
        browser
            .post("/api/artists", Some(json!({"name": name})))
            .await,
        StatusCode::CREATED,
    );
    artist["id"].as_i64().unwrap()
}

async fn release(browser: &mut Browser, title: Value, credit: Value) -> i64 {
    let release = status(
        browser
            .post(
                "/api/releases",
                Some(json!({
                    "title": title,
                    "artist_credit": {"entries": credit},
                    "media": [{"position": 1, "format": "cd", "tracks": []}],
                })),
            )
            .await,
        StatusCode::CREATED,
    );
    release["id"].as_i64().unwrap()
}

/// 初恋 (Hatsukoi) by 宇多田ヒカル (Hikaru Utada), and Café Bleu, credited
/// as The Council & Hikaru Utada.
async fn releases(browser: &mut Browser) -> (i64, i64, i64) {
    let utada = artist(
        browser,
        json!({"original": "宇多田ヒカル", "variants": [{"tag": "ja-Latn", "value": "Hikaru Utada"}]}),
    )
    .await;
    let council = artist(browser, json!({"original": "The Style Council"})).await;
    let hatsukoi = release(
        browser,
        json!({"original": "初恋", "variants": [{"tag": "ja-Latn", "value": "Hatsukoi"}]}),
        json!([{"artist_id": utada}]),
    )
    .await;
    let cafe = release(
        browser,
        json!({"original": "Café Bleu"}),
        json!([
            {"artist_id": council, "credited_name": {"original": "The Council"}, "join_phrase": " & "},
            {"artist_id": utada, "credited_name": {"original": "Hikki"}},
        ]),
    )
    .await;
    (hatsukoi, cafe, council)
}

async fn prefer_romaji(browser: &mut Browser) {
    status(
        browser
            .patch(
                "/api/me/preferences",
                json!({"display_variants": ["ja-Latn"]}),
            )
            .await,
        StatusCode::OK,
    );
}

/// The ids `path` lists with `query`, each as `name` calls it.
async fn listed(
    browser: &mut Browser,
    path: &str,
    rows: &str,
    query: &[(&str, &str)],
    names: &[(i64, &'static str)],
) -> Vec<&'static str> {
    let query = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(query)
        .finish();
    let page = status(
        browser.get(&format!("{path}?{query}")).await,
        StatusCode::OK,
    );
    let found: Vec<_> = page[rows]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            let id = row["id"].as_i64().unwrap();
            names.iter().find(|(of, _)| *of == id).unwrap().1
        })
        .collect();
    assert_eq!(page["total"], found.len(), "{query}");
    found
}

fn candidate(title: &str, strength: &str) -> Value {
    json!({
        "external_id": title, "url": "", "title": title, "artist_credit": "Somebody",
        "formats": [], "strength": strength, "why": "its name",
    })
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn suggested_links_are_found_and_sorted_by_what_they_show(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let (hatsukoi, cafe, council) = releases(&mut browser).await;
    let mut names = Vec::new();
    for (name, release, artist, source, candidates, best, hours) in [
        (
            "hatsukoi",
            Some(hatsukoi),
            None,
            "musicbrainz",
            json!([
                candidate("First Love", "good"),
                candidate("Première", "weak"),
                candidate("Third", "weak")
            ]),
            Some("good"),
            3,
        ),
        (
            "cafe",
            Some(cafe),
            None,
            "discogs",
            json!([candidate("cafe bleu (LP)", "strong")]),
            Some("strong"),
            2,
        ),
        (
            "council",
            None,
            Some(council),
            "discogs",
            json!([candidate("Weller", "weak"), candidate("Talbot", "weak")]),
            Some("weak"),
            1,
        ),
        (
            "nothing",
            Some(cafe),
            None,
            "musicbrainz",
            json!([]),
            None,
            4,
        ),
    ] {
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO suggested_links
                 (kind, release_id, artist_id, source, candidates, best, found_at)
             VALUES (CASE WHEN $1 IS NULL THEN 'artist' ELSE 'release' END::suggested_link_kind,
                     $1, $2, $3::metadata_source, $4, $5, now() - $6 * interval '1 hour')
             RETURNING id",
        )
        .bind(release)
        .bind(artist)
        .bind(source)
        .bind(candidates)
        .bind(best)
        .bind(hours)
        .fetch_one(&pool)
        .await
        .unwrap();
        names.push((id, name));
    }

    for (q, found) in [
        // A Release's title, and an Artist's name.
        ("hatsukoi", &["hatsukoi"][..]),
        ("初恋", &["hatsukoi"]),
        ("style council", &["council", "cafe", "nothing"]),
        // A Release's Artist, by the Artist's own name in any form, by the
        // name it is credited as, and by the credit as it reads.
        ("utada", &["cafe", "hatsukoi", "nothing"]),
        ("hikki", &["cafe", "nothing"]),
        ("the council & hikki", &["cafe", "nothing"]),
        // Any candidate's title or name.
        ("first love", &["hatsukoi"]),
        ("premiere", &["hatsukoi"]),
        ("talbot", &["council"]),
        (" ", &["council", "cafe", "hatsukoi", "nothing"]),
        // Not across two candidates, nor what isn't shown.
        ("weller talbot", &[]),
        ("its name", &[]),
        ("%", &[]),
    ] {
        assert_eq!(
            listed(
                &mut browser,
                "/api/suggested-links",
                "links",
                &[("q", q)],
                &names
            )
            .await,
            found,
            "{q}"
        );
    }

    for (sort, order, sorted) in [
        ("found_at", "", ["council", "cafe", "hatsukoi", "nothing"]),
        (
            "found_at",
            "asc",
            ["nothing", "hatsukoi", "cafe", "council"],
        ),
        // Café Bleu twice, The Style Council, 初恋; alike, newest first.
        ("name", "", ["cafe", "nothing", "council", "hatsukoi"]),
        ("name", "desc", ["hatsukoi", "council", "cafe", "nothing"]),
        ("source", "", ["council", "cafe", "hatsukoi", "nothing"]),
        ("source", "desc", ["hatsukoi", "nothing", "council", "cafe"]),
        ("strength", "", ["council", "hatsukoi", "cafe", "nothing"]),
        (
            "strength",
            "desc",
            ["cafe", "hatsukoi", "council", "nothing"],
        ),
        (
            "best_candidate",
            "",
            ["cafe", "hatsukoi", "council", "nothing"],
        ),
        (
            "best_candidate",
            "desc",
            ["council", "hatsukoi", "cafe", "nothing"],
        ),
        ("candidates", "", ["cafe", "council", "hatsukoi", "nothing"]),
        (
            "candidates",
            "desc",
            ["hatsukoi", "council", "cafe", "nothing"],
        ),
    ] {
        let mut query = vec![("sort", sort)];
        if !order.is_empty() {
            query.push(("order", order));
        }
        assert_eq!(
            listed(
                &mut browser,
                "/api/suggested-links",
                "links",
                &query,
                &names
            )
            .await,
            sorted,
            "{sort} {order}"
        );
    }
    // By the name the User is shown: Hatsukoi, before The Style Council.
    prefer_romaji(&mut browser).await;
    assert_eq!(
        listed(
            &mut browser,
            "/api/suggested-links",
            "links",
            &[("sort", "name")],
            &names
        )
        .await,
        ["cafe", "nothing", "hatsukoi", "council"]
    );

    // The dismissed ones, by when: the newest first unless asked.
    for ((id, _), hours) in names.iter().zip([2, 1, 3]) {
        sqlx::query(
            "UPDATE suggested_links SET dismissed = true, dismissed_by_name = 'Kim',
                 dismissed_at = now() - $2 * interval '1 hour' WHERE id = $1",
        )
        .bind(id)
        .bind(hours)
        .execute(&pool)
        .await
        .unwrap();
    }
    for (order, sorted) in [
        ("desc", ["cafe", "hatsukoi", "council"]),
        ("asc", ["council", "hatsukoi", "cafe"]),
    ] {
        let query = [
            ("dismissed", "true"),
            ("sort", "dismissed_at"),
            ("order", order),
        ];
        assert_eq!(
            listed(
                &mut browser,
                "/api/suggested-links",
                "links",
                &query,
                &names
            )
            .await,
            sorted,
            "{order}"
        );
    }
    let refused = browser.get("/api/suggested-links?sort=nothing").await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn found_albums_are_found_and_sorted_by_what_they_show(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let (agent, _) = server.register("nas").await;
    let (hatsukoi, cafe, _) = releases(&mut browser).await;
    let library: i64 = sqlx::query_scalar(
        "INSERT INTO media_libraries
             (name, agent_id, root_path, folder_pattern, medium_pattern, track_pattern)
         VALUES ('Lossless', $1, '/srv/lossless', '{album}', '', '{track}') RETURNING id",
    )
    .bind(agent)
    .fetch_one(&pool)
    .await
    .unwrap();
    let collection = status(
        browser
            .post("/api/collections", Some(json!({"name": "Shelf"})))
            .await,
        StatusCode::CREATED,
    );
    let first_mbid = "65000000-0000-4000-8000-000000000001";
    let second_mbid = "65000000-0000-4000-8000-000000000002";
    let online = |mbid: &str, title: &str, artist: &str, strength: &str| {
        json!({
            "source": "musicbrainz", "musicbrainz_id": mbid, "title": title, "artist": artist,
            "matched_by": "names", "strength": strength, "why": "its name",
        })
    };
    let log = |engine: &str, version: &str| {
        json!([{"path": "rip.log", "log": {
            "engine": engine, "engine_version": version, "range": false, "tracks": [],
        }}])
    };
    let new_copy = json!({"kind": "new_digital_copy", "collection_id": collection["id"]});
    let mut names = Vec::new();
    for (name, folder, tags, suggestions, choice, copy, logs) in [
        // Proposed as its best suggestion, a release that isn't here.
        (
            "online",
            "b/one",
            Some(("Tagged", "Tagger")),
            json!([
                online(first_mbid, "Paris Match", "Weller", "good"),
                online(second_mbid, "Runner-up", "Second", "weak")
            ]),
            None,
            None,
            log("eac", "1.6"),
        ),
        // Proposed as its second suggestion, which an Administrator chose.
        (
            "second",
            "D/two",
            None,
            json!([
                online(first_mbid, "Not chosen", "Nobody", "strong"),
                online(second_mbid, "Étude", "Argerich", "weak")
            ]),
            Some(json!({"from": "musicbrainz", "musicbrainz_id": second_mbid})),
            Some(new_copy),
            log("eac", "1.10"),
        ),
        // Proposed as a Release here, which no suggestion names.
        (
            "ours",
            "a/three",
            None,
            json!([]),
            Some(json!({"from": "release", "release_id": hatsukoi})),
            None,
            json!([]),
        ),
        // Proposed as a Release here that was suggested.
        (
            "suggested",
            "e/four",
            None,
            json!([{
                "source": "discurator", "release_id": cafe, "title": "Café Bleu",
                "artist": "The Council", "matched_by": "barcode", "strength": "strong",
                "why": "its barcode",
            }]),
            None,
            None,
            log("xld", "2023"),
        ),
        // Nothing suggested, nothing chosen: it needs a Release.
        (
            "needs one",
            "C/five",
            Some(("Zebra", "")),
            json!([]),
            None,
            None,
            json!([]),
        ),
    ] {
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO found_albums (media_library_id, folder, title, album_artist, track_count,
                                       suggestions, matched_at, release_choice, copy_choice, logs)
             VALUES ($1, $2, $3, $4, 2, $5, now(), $6, $7, $8) RETURNING id",
        )
        .bind(library)
        .bind(folder)
        .bind(tags.map(|(title, _)| title))
        .bind(tags.map(|(_, artist)| artist))
        .bind(suggestions)
        .bind(choice)
        .bind(copy)
        .bind(logs)
        .fetch_one(&pool)
        .await
        .unwrap();
        names.push((id, name));
    }
    status(
        browser
            .post(
                "/api/copies",
                Some(json!({
                    "release_id": cafe, "collection_id": collection["id"], "kind": "physical",
                })),
            )
            .await,
        StatusCode::CREATED,
    );
    let path = format!("/api/media-libraries/{library}/found-albums");

    for (q, found) in [
        // The folder and the tags.
        ("d/two", &["second"][..]),
        ("tagged", &["online"]),
        // The suggestion the proposal goes by, and no other.
        ("paris match", &["online"]),
        ("weller", &["online"]),
        ("etude", &["second"]),
        ("argerich", &["second"]),
        ("runner-up", &[]),
        ("not chosen", &[]),
        // A Release here, by every form of its title and Artist.
        ("初恋", &["ours"]),
        ("hatsukoi", &["ours"]),
        ("cafe bleu", &["suggested"]),
        ("utada", &["ours", "suggested"]),
        ("style council", &["suggested"]),
        ("hikki", &["suggested"]),
        ("%", &[]),
    ] {
        assert_eq!(
            listed(&mut browser, &path, "found_albums", &[("q", q)], &names).await,
            found,
            "{q}"
        );
    }

    for (sort, order, sorted) in [
        (
            "folder",
            "",
            ["ours", "online", "needs one", "second", "suggested"],
        ),
        (
            "folder",
            "desc",
            ["suggested", "second", "needs one", "online", "ours"],
        ),
        (
            "log",
            "",
            ["second", "online", "suggested", "ours", "needs one"],
        ),
        (
            "log",
            "desc",
            ["suggested", "online", "second", "ours", "needs one"],
        ),
        (
            "strength",
            "",
            ["second", "online", "suggested", "ours", "needs one"],
        ),
        (
            "strength",
            "desc",
            ["suggested", "online", "second", "ours", "needs one"],
        ),
        // Café Bleu, Étude, Paris Match, 初恋.
        (
            "release",
            "",
            ["suggested", "second", "online", "ours", "needs one"],
        ),
        (
            "release",
            "desc",
            ["ours", "online", "second", "suggested", "needs one"],
        ),
        // The files of its Copy, a new Digital Copy, and Holdings only.
        (
            "copy",
            "",
            ["suggested", "second", "ours", "online", "needs one"],
        ),
        (
            "copy",
            "desc",
            ["ours", "online", "second", "suggested", "needs one"],
        ),
    ] {
        let mut query = vec![("sort", sort)];
        if !order.is_empty() {
            query.push(("order", order));
        }
        assert_eq!(
            listed(&mut browser, &path, "found_albums", &query, &names).await,
            sorted,
            "{sort} {order}"
        );
    }
    // By the title the User is shown: Hatsukoi, before Paris Match.
    prefer_romaji(&mut browser).await;
    assert_eq!(
        listed(
            &mut browser,
            &path,
            "found_albums",
            &[("sort", "release")],
            &names
        )
        .await,
        ["suggested", "second", "ours", "online", "needs one"]
    );
    let refused = browser.get(&format!("{path}?sort=nothing")).await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
}
