//! MusicBrainz (`/api/musicbrainz`) and snapshots
//! (`/api/releases/{id}/snapshots`), against a fake MusicBrainz serving
//! recorded responses (`tests/fixtures/musicbrainz/`).

use crate::support;

use std::time::{Duration, Instant};

use axum::http::StatusCode;
use discurator_server::{
    VERSION,
    auth::{self, Identity, session},
    musicbrainz::{MusicBrainz, Settings},
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{
    Browser, Response,
    fake_musicbrainz::{CONTACT, FakeMusicBrainz, fixture},
};

/// SINGLE COLLECTION VOL.2: two CDs, in Japanese, with a Latin
/// pseudo-release.
const SINGLE_COLLECTION: &str = "1d231286-61e1-45b4-8d83-a83638088cb4";
const SINGLE_COLLECTION_LATIN: &str = "31cfb8aa-35d7-4d77-ab00-40ea803ae184";
/// The Wall (JP CD): two CDs with two disc IDs each.
const THE_WALL: &str = "d4611812-e7cd-42bf-885a-b1cea9fd52bc";
/// The Wall's first CD, on four releases.
const THE_WALL_DISC_1: &str = "Np79JDZLQ0Phu_eAfZlSdd6jWNo-";
/// The artists' MusicBrainz IDs.
const UTADA: &str = "b539e453-c4fe-47e3-8a07-8517eac74429";
const PINK_FLOYD: &str = "83d91898-7763-47d7-b03b-b92132375c47";

/// A fake MusicBrainz, and a browser signed in to an app that asks it.
async fn setup(pool: &PgPool) -> (FakeMusicBrainz, Browser) {
    let fake = FakeMusicBrainz::start().await;
    let browser = signed_in(pool, fake.client()).await;
    (fake, browser)
}

async fn signed_in(pool: &PgPool, musicbrainz: MusicBrainz) -> Browser {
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
    let token = session::create(pool, user.id, support::SESSION_LIFETIME)
        .await
        .unwrap();
    let mut browser = Browser::new(support::app_with_musicbrainz(pool.clone(), musicbrainz));
    browser.cookies.insert(session::COOKIE.to_owned(), token);
    browser
}

fn assert_ok(response: &Response) {
    assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
}

fn assert_error(response: &Response, status: StatusCode, code: &str) {
    assert_eq!(response.status, status, "{:?}", response.body);
    assert_eq!(response.body["code"], code, "{:?}", response.body);
}

/// A Release linked to the MusicBrainz release `musicbrainz_id`.
async fn linked_release(browser: &mut Browser, musicbrainz_id: &str) -> i64 {
    let artist = browser
        .post(
            "/api/artists",
            Some(json!({"name": {"original": "宇多田ヒカル"}})),
        )
        .await;
    assert_eq!(artist.status, StatusCode::CREATED, "{:?}", artist.body);
    let release = browser
        .post(
            "/api/releases",
            Some(json!({
                "title": {"original": "Utada Hikaru SINGLE COLLECTION VOL.2"},
                "artist_credit": {"entries": [{"artist_id": artist.body["id"]}]},
                "musicbrainz_id": musicbrainz_id,
            })),
        )
        .await;
    assert_eq!(release.status, StatusCode::CREATED, "{:?}", release.body);
    release.body["id"].as_i64().unwrap()
}

fn titles(medium: &Value) -> Vec<&str> {
    medium["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|track| track["title"].as_str().unwrap())
        .collect()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_multi_disc_release_has_its_disc_ids(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    let response = browser
        .get(&format!("/api/musicbrainz/releases/{THE_WALL}"))
        .await;
    assert_ok(&response);
    let release = &response.body;
    assert_eq!(release["id"], THE_WALL);
    assert_eq!(release["title"], "The Wall");
    assert_eq!(release["artist"], "Pink Floyd");
    assert_eq!(release["artist_credit"][0]["name"], "Pink Floyd");
    assert_eq!(release["artist_credit"][0]["credited_name"], Value::Null);
    assert_eq!(release["country"], "JP");
    // MusicBrainz has "" for the unknown date.
    assert_eq!(release["date"], Value::Null);
    assert_eq!(
        release["labels"],
        json!([{
            "id": release["labels"][0]["id"],
            "name": "CBS",
            "catalogue_number": "CDCBS 88485",
        }])
    );
    assert_eq!(release["release_group"]["primary_type"], "Album");
    // The release has no genres of its own: its release group's.
    assert!(!release["genres"].as_array().unwrap().is_empty());
    assert_eq!(release["release_id"], Value::Null);

    let media = release["media"].as_array().unwrap();
    assert_eq!(media.len(), 2);
    assert_eq!(media[0]["position"], 1);
    assert_eq!(media[0]["format"], "CD");
    assert_eq!(
        media[0]["disc_ids"],
        json!([THE_WALL_DISC_1, "yjzHv15_dg0fUkm.DSOyWnPF1_0-"])
    );
    assert_eq!(
        media[1]["disc_ids"],
        json!([
            "7utVIFln1ePm_PG61fBzr.C2JZU-",
            "wKifXuqn7OAuMplc7B9Zz2Ns6K8-"
        ])
    );
    let first = &media[0]["tracks"][0];
    assert_eq!(first["position"], 1);
    assert_eq!(first["number"], "1");
    assert_eq!(first["title"], "In the Flesh?");
    assert_eq!(first["length_ms"], 199_560);
    // The release's credit: not repeated on every Track.
    assert_eq!(first["artist_credit"], Value::Null);
    assert_eq!(titles(&media[0]).len(), 13);
    assert_eq!(titles(&media[1])[0], "Hey You");

    // One request, asking for everything a Release is filled from, with
    // the User-Agent MusicBrainz asks for.
    let requests = fake.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, format!("/ws/2/release/{THE_WALL}"));
    assert_eq!(
        requests[0].query["inc"],
        "labels recordings media discids artist-credits tags genres aliases release-rels \
         release-groups isrcs"
    );
    assert_eq!(
        requests[0].user_agent,
        format!("Discurator/{VERSION} ( {CONTACT} )")
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_japanese_release_leads_to_its_latin_pseudo_release(pool: PgPool) {
    let (_fake, mut browser) = setup(&pool).await;
    let response = browser
        .get(&format!("/api/musicbrainz/releases/{SINGLE_COLLECTION}"))
        .await;
    assert_ok(&response);
    let release = &response.body;
    assert_eq!(release["title"], "Utada Hikaru SINGLE COLLECTION VOL.2");
    assert_eq!(release["language"], "jpn");
    assert_eq!(release["script"], "Jpan");
    assert_eq!(release["date"], "2010-11-24");
    assert_eq!(release["barcode"], "4988006225596");
    assert_eq!(release["labels"][0]["catalogue_number"], "TOCT-27027");
    assert_eq!(release["labels"][1]["catalogue_number"], "TOCT-27028");
    assert_eq!(
        release["pseudo_releases"],
        json!([{
            "id": SINGLE_COLLECTION_LATIN,
            "title": "Single Collection, Volume 2",
            "language": "jpn",
            "script": "Latn",
        }])
    );
    assert_eq!(release["pseudo_release_of"], Value::Null);
    assert_eq!(
        release["media"][0]["disc_ids"],
        json!(["b..efRQcGdhnfjsDJvyX.tRAtdA-"])
    );
    assert_eq!(release["media"][1]["tracks"][0]["title"], "嵐の女神");
    assert_eq!(release["genres"][0]["name"], "j-pop");

    // The artist's other names, for Variants of the Artist's name.
    let credit = &release["artist_credit"][0];
    assert_eq!(credit["name"], "宇多田ヒカル");
    assert_eq!(credit["sort_name"], "Utada, Hikaru");
    let aliases = credit["aliases"].as_array().unwrap();
    assert!(
        aliases.contains(&json!({
            "name": "Hikaru Utada",
            "sort_name": "Utada, Hikaru",
            "locale": "en",
            "kind": "Artist name",
            "primary": true,
        })),
        "{aliases:?}"
    );

    // The pseudo-release has the same tracklist in Latin script.
    let response = browser
        .get(&format!(
            "/api/musicbrainz/releases/{SINGLE_COLLECTION_LATIN}"
        ))
        .await;
    assert_ok(&response);
    let pseudo = &response.body;
    assert_eq!(pseudo["status"], "Pseudo-Release");
    assert_eq!(pseudo["script"], "Latn");
    assert_eq!(pseudo["pseudo_release_of"]["id"], SINGLE_COLLECTION);
    assert_eq!(pseudo["pseudo_releases"], json!([]));
    assert_eq!(pseudo["media"][1]["tracks"][0]["title"], "Arashi no Megami");
    assert_eq!(
        titles(&pseudo["media"][0]).len(),
        titles(&release["media"][0]).len()
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_unknown_release_is_not_found(pool: PgPool) {
    let (_fake, mut browser) = setup(&pool).await;
    let response = browser
        .get("/api/musicbrainz/releases/00000000-0000-0000-0000-000000000000")
        .await;
    assert_error(&response, StatusCode::NOT_FOUND, "not_found");
    let response = browser.get("/api/musicbrainz/releases/not-a-uuid").await;
    assert_error(&response, StatusCode::NOT_FOUND, "not_found");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn releases_are_found_by_barcode(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    let linked = linked_release(&mut browser, "bda29f4e-4af3-406a-b536-14892aa635af").await;
    let response = browser
        .get("/api/musicbrainz/releases?barcode=5099902894423")
        .await;
    assert_ok(&response);
    assert_eq!(response.body["total"], 3);
    let releases = response.body["releases"].as_array().unwrap();
    let ids: Vec<&str> = releases
        .iter()
        .map(|release| release["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        [
            "6bbd7578-e00e-4e85-a0ea-2a7e397f12ba",
            "bda29f4e-4af3-406a-b536-14892aa635af",
            "7fb27a88-9c8f-4fb7-a0db-2b26b66e0800",
        ]
    );
    let first = &releases[0];
    assert_eq!(first["score"], 100);
    assert_eq!(first["artist"], "Pink Floyd");
    assert_eq!(first["barcode"], "5099902894423");
    assert_eq!(first["date"], "2016-01-15");
    assert_eq!(first["country"], "XE");
    assert_eq!(
        first["media"],
        json!([
            {"position": null, "format": "CD", "title": null, "track_count": 13},
            {"position": null, "format": "CD", "title": null, "track_count": 13},
        ])
    );
    assert_eq!(first["release_group"]["primary_type"], "Album");
    // Which ones a Release is already linked to.
    assert_eq!(first["release_id"], Value::Null);
    assert_eq!(releases[1]["release_id"], linked);

    let requests = fake.requests();
    assert_eq!(requests[0].path, "/ws/2/release");
    assert_eq!(requests[0].query["query"], r#"barcode:"5099902894423""#);
    assert_eq!(requests[0].query["limit"], "25");
    assert_eq!(requests[0].query["offset"], "0");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn releases_are_found_by_catalogue_number_and_text(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    let response = browser
        .get("/api/musicbrainz/releases?catalogue_number=TOCT-27027")
        .await;
    assert_ok(&response);
    assert_eq!(response.body["total"], 1);
    assert_eq!(response.body["releases"][0]["id"], SINGLE_COLLECTION);
    assert_eq!(response.body["releases"][0]["script"], "Jpan");

    let response = browser
        .get("/api/musicbrainz/releases?q=%E5%88%9D%E6%81%8B&limit=5&offset=10")
        .await;
    assert_ok(&response);
    assert_eq!(response.body, json!({"releases": [], "total": 0}));
    let requests = fake.requests();
    assert_eq!(requests[1].query["query"], "初恋");
    assert_eq!(requests[1].query["limit"], "5");
    assert_eq!(requests[1].query["offset"], "10");

    // Together, all must match.
    browser
        .get("/api/musicbrainz/releases?q=wall&barcode=5099902894423")
        .await;
    assert_eq!(
        fake.requests()[2].query["query"],
        r#"(wall) AND barcode:"5099902894423""#
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_search_needs_something_to_search_for(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    for uri in [
        "/api/musicbrainz/releases",
        "/api/musicbrainz/releases?q=%20",
        "/api/musicbrainz/releases?q=wall&limit=0",
        "/api/musicbrainz/releases?q=wall&limit=101",
        "/api/musicbrainz/releases?q=wall&page=2",
    ] {
        let response = browser.get(uri).await;
        assert_error(&response, StatusCode::BAD_REQUEST, "bad_request");
    }
    assert!(fake.requests().is_empty());
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_disc_id_on_several_releases_matches_them_all(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    let linked = linked_release(&mut browser, THE_WALL).await;
    let response = browser
        .get(&format!("/api/musicbrainz/discids/{THE_WALL_DISC_1}"))
        .await;
    assert_ok(&response);
    let body = &response.body;
    assert_eq!(body["disc_id"], THE_WALL_DISC_1);
    assert_eq!(body["matched_by"], "disc_id");
    let matches = body["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 4);
    for found in matches {
        assert_eq!(found["release"]["title"], "The Wall");
        // The first CD of each.
        assert_eq!(found["medium_positions"], json!([1]));
    }
    let wall = matches
        .iter()
        .find(|found| found["release"]["id"] == THE_WALL)
        .unwrap();
    assert_eq!(wall["release"]["release_id"], linked);
    assert_eq!(wall["release"]["media"].as_array().unwrap().len(), 2);

    let request = &fake.requests()[0];
    assert_eq!(request.path, format!("/ws/2/discid/{THE_WALL_DISC_1}"));
    assert_eq!(request.query["cdstubs"], "no");
    assert!(!request.query.contains_key("toc"));
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_unknown_disc_id_falls_back_to_its_table_of_contents(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    let unknown = "aaaaaaaaaaaaaaaaaaaaaaaaaaa-";
    let toc = "1+13+177167+150+15050+26475+41415+49030+67027+92247+105020+114405+130282+146482+\
               165725+172120";
    let response = browser
        .get(&format!(
            "/api/musicbrainz/discids/{unknown}?toc={}",
            toc.replace('+', "%2B")
        ))
        .await;
    assert_ok(&response);
    assert_eq!(response.body["matched_by"], "toc");
    let matches = response.body["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 25);
    assert_eq!(matches[0]["release"]["title"], "The Wall");
    assert_eq!(matches[0]["medium_positions"], json!([]));
    // Sent as MusicBrainz shows it: spaces, as +s.
    assert_eq!(fake.requests()[0].query["toc"], toc.replace('+', " "));

    // Without one, nothing matches: an empty answer, not a 404.
    let response = browser
        .get(&format!("/api/musicbrainz/discids/{unknown}"))
        .await;
    assert_ok(&response);
    assert_eq!(
        response.body,
        json!({"disc_id": unknown, "matched_by": null, "matches": []})
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn malformed_disc_ids_and_tables_of_contents_are_refused(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    for uri in [
        "/api/musicbrainz/discids/short-",
        "/api/musicbrainz/discids/aaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "/api/musicbrainz/discids/aaaaaaaaaaaaaaaaaaaaaaaaaaa-?toc=1+2+3",
        "/api/musicbrainz/discids/aaaaaaaaaaaaaaaaaaaaaaaaaaa-?toc=one",
    ] {
        let response = browser.get(uri).await;
        assert_error(&response, StatusCode::BAD_REQUEST, "bad_request");
    }
    assert!(fake.requests().is_empty());
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_busy_musicbrainz_is_retried(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    fake.busy_for(2, None);
    let response = browser
        .get(&format!("/api/musicbrainz/releases/{THE_WALL}"))
        .await;
    assert_ok(&response);
    assert_eq!(response.body["title"], "The Wall");
    let requests = fake.requests();
    assert_eq!(requests.len(), 3);
    // Backing off: 20 ms, then 40 ms.
    assert!(requests[2].at - requests[1].at >= Duration::from_millis(40));
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn retry_after_is_honoured(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    fake.busy_for(1, Some("1"));
    let began = Instant::now();
    let response = browser
        .get(&format!("/api/musicbrainz/releases/{THE_WALL}"))
        .await;
    assert_ok(&response);
    assert!(
        began.elapsed() >= Duration::from_secs(1),
        "{:?}",
        began.elapsed()
    );
    let requests = fake.requests();
    assert_eq!(requests.len(), 2);
    assert!(requests[1].at - requests[0].at >= Duration::from_secs(1));
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_musicbrainz_that_stays_busy_is_an_upstream_error(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    fake.busy_for(10, Some("0"));
    let response = browser
        .get(&format!("/api/musicbrainz/releases/{THE_WALL}"))
        .await;
    assert_error(&response, StatusCode::BAD_GATEWAY, "upstream");
    // The first try and three retries.
    assert_eq!(fake.requests().len(), 4);

    // Told to wait longer than is worth it: no retry at all.
    let fake = FakeMusicBrainz::start().await;
    fake.busy_for(1, Some("3600"));
    let mut browser = signed_in(&pool, fake.client()).await;
    let response = browser
        .get(&format!("/api/musicbrainz/releases/{THE_WALL}"))
        .await;
    assert_error(&response, StatusCode::BAD_GATEWAY, "upstream");
    assert_eq!(fake.requests().len(), 1);
}

/// Refused because MusicBrainz as a whole is overloaded, a person's lookup
/// is tried more often than one refused for this server's own rate.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_overloaded_musicbrainz_is_retried_more_often(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    let url = format!("/api/musicbrainz/releases/{THE_WALL}");
    fake.overloaded_for(10, Some("0"));
    let response = browser.get(&url).await;
    assert_ok(&response);
    assert_eq!(response.body["title"], "The Wall");
    let requests = fake.requests();
    assert_eq!(requests.len(), 11);
    // Still no faster than the client's interval, with 5 ms for the timer
    // and the way there.
    for pair in requests.windows(2) {
        assert!(pair[1].at - pair[0].at >= Duration::from_millis(15));
    }

    // It gives up all the same.
    fake.clear_requests();
    fake.overloaded_for(100, Some("0"));
    let response = browser.get(&url).await;
    assert_error(&response, StatusCode::BAD_GATEWAY, "upstream");
    assert_eq!(fake.requests().len(), 11);
}

/// A background run's request, refused because MusicBrainz is overloaded,
/// waits by itself: a person's lookup goes meanwhile. One refused for this
/// server's rate holds everyone off.
#[tokio::test]
async fn an_overload_delays_only_the_request_refused() {
    let id = THE_WALL.parse().unwrap();
    for overloaded in [true, false] {
        let fake = FakeMusicBrainz::start().await;
        let client = fake.client();
        if overloaded {
            fake.overloaded_for(1, Some("1"));
        } else {
            fake.busy_for(1, Some("1"));
        }
        let background = tokio::spawn({
            let client = client.background();
            async move { client.release(id).await }
        });
        fake.wait_for(&format!("/ws/2/release/{THE_WALL}")).await;
        // The refusal is on its way back: let the client act on it.
        tokio::time::sleep(Duration::from_millis(200)).await;
        client.release(id).await.unwrap();
        background.await.unwrap().unwrap();
        let requests = fake.requests();
        assert_eq!(requests.len(), 3);
        let waited = requests[1].at - requests[0].at;
        assert_eq!(
            waited < Duration::from_millis(900),
            overloaded,
            "{waited:?}"
        );
        assert!(requests[2].at - requests[0].at >= Duration::from_millis(1000));
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_unreachable_musicbrainz_is_an_upstream_error(pool: PgPool) {
    // Nothing listens on the discard port.
    let client = MusicBrainz::new(Settings::new("http://127.0.0.1:9/ws/2", None));
    let mut browser = signed_in(&pool, client).await;
    let response = browser
        .get(&format!("/api/musicbrainz/releases/{THE_WALL}"))
        .await;
    assert_error(&response, StatusCode::BAD_GATEWAY, "upstream");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_answer_over_the_size_limit_is_an_upstream_error(pool: PgPool) {
    let fake = FakeMusicBrainz::start().await;
    // The Wall's lookup is 110 KB, its barcode search 5 KB.
    let client = MusicBrainz::new(Settings {
        max_response_bytes: 64 * 1024,
        ..fake.client().settings().clone()
    });
    let mut browser = signed_in(&pool, client).await;
    let response = browser
        .get(&format!("/api/musicbrainz/releases/{THE_WALL}"))
        .await;
    assert_error(&response, StatusCode::BAD_GATEWAY, "upstream");
    assert_eq!(
        response.body["message"],
        "MusicBrainz's answer was too large"
    );
    assert_eq!(fake.requests().len(), 1, "it isn't retried");
    let search = browser
        .get("/api/musicbrainz/releases?barcode=5099902894423")
        .await;
    assert_ok(&search);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn musicbrainz_needs_a_signed_in_user(pool: PgPool) {
    let fake = FakeMusicBrainz::start().await;
    let mut browser = Browser::new(support::app_with_musicbrainz(pool, fake.client()));
    for uri in [
        "/api/musicbrainz/releases?q=wall".to_owned(),
        format!("/api/musicbrainz/releases/{THE_WALL}"),
        format!("/api/musicbrainz/discids/{THE_WALL_DISC_1}"),
        "/api/releases/1/snapshots".to_owned(),
    ] {
        let response = browser.get(&uri).await;
        assert_error(&response, StatusCode::UNAUTHORIZED, "unauthenticated");
    }
    assert!(fake.requests().is_empty());
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_linked_release_keeps_snapshots_of_its_release_and_pseudo_releases(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    let id = linked_release(&mut browser, SINGLE_COLLECTION).await;
    let snapshots = browser.get(&format!("/api/releases/{id}/snapshots")).await;
    assert_ok(&snapshots);
    assert_eq!(snapshots.body, json!({"snapshots": []}));

    let response = browser
        .post(
            &format!("/api/releases/{id}/snapshots"),
            Some(json!({"source": "musicbrainz"})),
        )
        .await;
    assert_ok(&response);
    let snapshots = response.body["snapshots"].as_array().unwrap().clone();
    assert_eq!(snapshots.len(), 2);
    let mut external_ids: Vec<&str> = snapshots
        .iter()
        .map(|snapshot| snapshot["external_id"].as_str().unwrap())
        .collect();
    external_ids.sort();
    assert_eq!(external_ids, [SINGLE_COLLECTION, SINGLE_COLLECTION_LATIN]);
    for snapshot in &snapshots {
        assert_eq!(snapshot["source"], "musicbrainz");
        assert_eq!(snapshot["latest"], true);
        assert_eq!(snapshot["fetched_at"], snapshot["checked_at"]);
    }
    let paths: Vec<String> = fake.requests().into_iter().map(|r| r.path).collect();
    assert_eq!(
        paths,
        [
            format!("/ws/2/release/{SINGLE_COLLECTION}"),
            format!("/ws/2/release/{SINGLE_COLLECTION_LATIN}"),
        ]
    );

    // The document, as MusicBrainz sent it.
    let main = snapshots
        .iter()
        .find(|snapshot| snapshot["external_id"] == SINGLE_COLLECTION)
        .unwrap();
    let response = browser
        .get(&format!("/api/releases/{id}/snapshots/{}", main["id"]))
        .await;
    assert_ok(&response);
    assert_eq!(
        response.body["payload"],
        fixture(&format!("release-{SINGLE_COLLECTION}.json"))
    );

    // Fetching it again unchanged only records the check.
    let response = browser
        .post(
            &format!("/api/releases/{id}/snapshots"),
            Some(json!({"source": "musicbrainz"})),
        )
        .await;
    assert_ok(&response);
    let again = response.body["snapshots"].as_array().unwrap();
    assert_eq!(again.len(), 2);
    let main_again = again
        .iter()
        .find(|snapshot| snapshot["external_id"] == SINGLE_COLLECTION)
        .unwrap();
    assert_eq!(main_again["id"], main["id"]);
    assert_eq!(main_again["fetched_at"], main["fetched_at"]);
    assert_ne!(main_again["checked_at"], main["checked_at"]);

    // Looking the release up keeps it too. When it changed upstream, that
    // is a new version, and the old one stays.
    let mut changed = fixture(&format!("release-{SINGLE_COLLECTION}.json"));
    changed["barcode"] = json!("4988006225597");
    fake.serve(
        &format!("/ws/2/release/{SINGLE_COLLECTION}"),
        changed.clone(),
    );
    let response = browser
        .get(&format!("/api/musicbrainz/releases/{SINGLE_COLLECTION}"))
        .await;
    assert_ok(&response);
    assert_eq!(response.body["release_id"], id);
    assert_eq!(response.body["barcode"], "4988006225597");
    let response = browser.get(&format!("/api/releases/{id}/snapshots")).await;
    let snapshots = response.body["snapshots"].as_array().unwrap();
    assert_eq!(snapshots.len(), 3);
    let versions: Vec<&Value> = snapshots
        .iter()
        .filter(|snapshot| snapshot["external_id"] == SINGLE_COLLECTION)
        .collect();
    assert_eq!(versions.len(), 2);
    // Newest first.
    assert_eq!(versions[0]["latest"], true);
    assert_eq!(versions[1]["latest"], false);
    assert_eq!(versions[1]["id"], main["id"]);
    let newest = browser
        .get(&format!(
            "/api/releases/{id}/snapshots/{}",
            versions[0]["id"]
        ))
        .await;
    assert_eq!(newest.body["payload"], changed);

    // Searches aren't kept.
    browser
        .get("/api/musicbrainz/releases?catalogue_number=TOCT-27027")
        .await;
    let response = browser.get(&format!("/api/releases/{id}/snapshots")).await;
    assert_eq!(response.body["snapshots"].as_array().unwrap().len(), 3);

    // Deleting the Release deletes its snapshots.
    let response = browser.delete(&format!("/api/releases/{id}")).await;
    assert_eq!(response.status, StatusCode::NO_CONTENT);
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM source_snapshots")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn snapshots_need_a_linked_release(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    let musicbrainz = json!({"source": "musicbrainz"});

    let response = browser
        .post("/api/releases/12345/snapshots", Some(musicbrainz.clone()))
        .await;
    assert_error(&response, StatusCode::NOT_FOUND, "not_found");
    let response = browser.get("/api/releases/12345/snapshots").await;
    assert_error(&response, StatusCode::NOT_FOUND, "not_found");

    // Linked to a release MusicBrainz no longer has.
    let gone = linked_release(&mut browser, "00000000-0000-0000-0000-000000000000").await;
    let response = browser
        .post(
            &format!("/api/releases/{gone}/snapshots"),
            Some(musicbrainz.clone()),
        )
        .await;
    assert_error(&response, StatusCode::CONFLICT, "conflict");

    // Not linked at all.
    let release = browser.get(&format!("/api/releases/{gone}")).await;
    let artist_id = &release.body["artist_credit"]["entries"][0]["artist"]["id"];
    let response = browser
        .put(
            &format!("/api/releases/{gone}"),
            json!({
                "title": {"original": "Unlinked"},
                "artist_credit": {"entries": [{"artist_id": artist_id}]},
            }),
        )
        .await;
    assert_ok(&response);
    let response = browser
        .post(
            &format!("/api/releases/{gone}/snapshots"),
            Some(musicbrainz),
        )
        .await;
    assert_error(&response, StatusCode::CONFLICT, "conflict");
    let response = browser
        .post(
            &format!("/api/releases/{gone}/snapshots"),
            Some(json!({"source": "discogs"})),
        )
        .await;
    // Not linked to Discogs either (and this app has no Discogs token).
    assert_error(&response, StatusCode::CONFLICT, "conflict");
    let response = browser
        .post(
            &format!("/api/releases/{gone}/snapshots"),
            Some(json!({"source": "allmusic"})),
        )
        .await;
    assert_error(&response, StatusCode::BAD_REQUEST, "bad_request");
    let response = browser
        .get(&format!("/api/releases/{gone}/snapshots/1"))
        .await;
    assert_error(&response, StatusCode::NOT_FOUND, "not_found");
    assert_eq!(fake.requests().len(), 1);
}

// --- Creating Releases and pulling fields ---

/// Create a Release from the MusicBrainz release `id`; returns the
/// response's body (`{release, warnings}`).
async fn import(browser: &mut Browser, id: &str) -> Value {
    let response = browser
        .post(
            "/api/releases/import",
            Some(json!({"source": "musicbrainz", "external_id": id})),
        )
        .await;
    assert_eq!(response.status, StatusCode::CREATED, "{:?}", response.body);
    response.body
}

/// The diff's entry for `field`.
fn field<'a>(diff: &'a Value, field: &str) -> &'a Value {
    diff["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["field"] == field)
        .unwrap_or_else(|| panic!("no {field} in {diff:?}"))
}

/// The fields the diff says differ.
fn differing(diff: &Value) -> Vec<&str> {
    diff["fields"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["differs"] == true)
        .map(|entry| entry["field"].as_str().unwrap())
        .collect()
}

/// A Release's Track at `medium` and `track` (both from 1).
fn track(release: &Value, medium: usize, track: usize) -> &Value {
    &release["media"][medium - 1]["tracks"][track - 1]
}

/// Every Track's id, in order.
fn track_ids(release: &Value) -> Vec<Value> {
    release["media"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|medium| medium["tracks"].as_array().unwrap())
        .map(|track| track["id"].clone())
        .collect()
}

/// The `PUT` body that stores `release` as it is: what an edit starts from.
fn input(release: &Value) -> Value {
    let credit = |credit: &Value| {
        json!({"entries": credit["entries"].as_array().unwrap().iter().map(|entry| json!({
            "artist_id": entry["artist"]["id"],
            "credited_name": entry["credited_name"],
            "join_phrase": entry["join_phrase"],
        })).collect::<Vec<_>>()})
    };
    let mut input = release.clone();
    let object = input.as_object_mut().unwrap();
    for derived in ["id", "front_image", "created_at", "updated_at", "revision"] {
        object.remove(derived);
    }
    object.insert(
        "artist_credit".to_owned(),
        credit(&release["artist_credit"]),
    );
    for medium in object["media"].as_array_mut().unwrap() {
        for track in medium["tracks"].as_array_mut().unwrap() {
            if !track["artist_credit"].is_null() {
                track["artist_credit"] = credit(&track["artist_credit"]);
            }
        }
    }
    input
}

/// The Variants of a Text as `[(tag, value)]`.
fn variants(text: &Value) -> Vec<(&str, &str)> {
    text["variants"]
        .as_array()
        .unwrap()
        .iter()
        .map(|variant| {
            (
                variant["tag"].as_str().unwrap(),
                variant["value"].as_str().unwrap(),
            )
        })
        .collect()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_multi_disc_release_is_created_from_musicbrainz(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    let imported = import(&mut browser, THE_WALL).await;
    assert_eq!(imported["warnings"], json!([]));
    let release = &imported["release"];
    let id = release["id"].as_i64().unwrap();
    assert_eq!(release["musicbrainz_id"], THE_WALL);
    assert_eq!(release["title"]["original"], "The Wall");
    assert_eq!(release["title"]["variants"], json!([]));
    assert_eq!(release["label"], "CBS");
    assert_eq!(release["catalogue_number"], "CDCBS 88485");
    assert_eq!(release["country"], "JP");
    // Unknown to MusicBrainz: none.
    assert_eq!(release["date"], Value::Null);
    assert_eq!(release["barcode"], Value::Null);
    // The release group's most-voted genre.
    assert_eq!(release["genre"], "progressive rock");
    assert_eq!(release["notes"], Value::Null);

    // Every Medium, with every disc ID its pressings have.
    let media = release["media"].as_array().unwrap();
    assert_eq!(media.len(), 2);
    assert_eq!(
        media[0]["disc_ids"],
        json!([THE_WALL_DISC_1, "yjzHv15_dg0fUkm.DSOyWnPF1_0-"])
    );
    assert_eq!(
        media[1]["disc_ids"],
        json!([
            "7utVIFln1ePm_PG61fBzr.C2JZU-",
            "wKifXuqn7OAuMplc7B9Zz2Ns6K8-"
        ])
    );
    assert_eq!(media[0]["title"], Value::Null);
    for medium in media {
        assert_eq!(medium["tracks"].as_array().unwrap().len(), 13);
    }
    let first = track(release, 1, 1);
    assert_eq!(first["number"], "1");
    assert_eq!(first["title"]["original"], "In the Flesh?");
    assert_eq!(first["length_ms"], 199_560);
    // The release's credit, not repeated.
    assert_eq!(first["artist_credit"], Value::Null);
    assert_eq!(
        track(release, 2, 6)["title"]["original"],
        "Comfortably Numb"
    );

    // Pink Floyd is a new Artist, linked to MusicBrainz, with the names
    // MusicBrainz has for it in other locales as Variants.
    let credit = &release["artist_credit"]["entries"][0];
    assert_eq!(credit["credited_name"], Value::Null);
    assert_eq!(credit["join_phrase"], "");
    let artist = browser
        .get(&format!("/api/artists/{}", credit["artist"]["id"]))
        .await;
    assert_ok(&artist);
    assert_eq!(artist.body["musicbrainz_id"], PINK_FLOYD);
    assert_eq!(artist.body["sort_name"], "Pink Floyd");
    assert_eq!(artist.body["name"]["original"], "Pink Floyd");
    assert_eq!(
        variants(&artist.body["name"]),
        [("ja", "ピンク・フロイド"), ("ko", "핑크 플로이드")]
    );

    // The Wall has no pseudo-releases, so one request for it, and one for
    // whether its new Artist is one with a Discogs ID (#399). Its document
    // is the first snapshot, and every field was pulled from it.
    assert_eq!(
        fake.paths(),
        [
            format!("/ws/2/release/{THE_WALL}"),
            format!("/ws/2/artist/{PINK_FLOYD}"),
        ]
    );
    let snapshots = browser.get(&format!("/api/releases/{id}/snapshots")).await;
    let snapshots = snapshots.body["snapshots"].as_array().unwrap().clone();
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0]["external_id"], THE_WALL);
    let diff = browser
        .get(&format!("/api/releases/{id}/pull/musicbrainz"))
        .await;
    assert_ok(&diff);
    let diff = diff.body;
    assert_eq!(fake.requests().len(), 2, "the diff reads the snapshot");
    assert_eq!(diff["source"], "musicbrainz");
    assert_eq!(diff["external_id"], THE_WALL);
    assert_eq!(diff["snapshot"]["id"], snapshots[0]["id"]);
    assert_eq!(diff["related_snapshots"], json!([]));
    assert_eq!(differing(&diff), Vec::<&str>::new());
    assert_eq!(diff["current"], diff["upstream"]);
    let fields: Vec<&str> = diff["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["field"].as_str().unwrap())
        .collect();
    assert_eq!(
        fields,
        [
            "title",
            "title_variants",
            "artist_credit",
            "date",
            "label",
            "catalogue_number",
            "labels",
            "barcode",
            "country",
            "genre",
            "genres",
            "release_type",
            "packaging",
            "comes_with",
            "status",
            "original_date",
            "tracklist",
            "formats",
            "tracklist_variants",
            "isrcs",
        ]
    );
    for entry in diff["fields"].as_array().unwrap() {
        assert_eq!(
            entry["pulled"]["snapshot_id"], snapshots[0]["id"],
            "{entry}"
        );
        assert_eq!(
            entry["pulled"]["related_snapshot_ids"],
            json!([]),
            "{entry}"
        );
        assert_eq!(entry["changed_upstream"], false, "{entry}");
    }
    assert_eq!(
        diff["upstream"]["tracklist"][0]["disc_ids"],
        media[0]["disc_ids"]
    );

    // Created once: a second import is a conflict, before anything is
    // fetched.
    fake.clear_requests();
    let again = browser
        .post(
            "/api/releases/import",
            Some(json!({"source": "musicbrainz", "external_id": THE_WALL.to_uppercase()})),
        )
        .await;
    assert_error(&again, StatusCode::CONFLICT, "conflict");
    assert!(fake.requests().is_empty());
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_japanese_release_gets_latin_variants_from_its_pseudo_release(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    let imported = import(&mut browser, SINGLE_COLLECTION).await;
    assert_eq!(imported["warnings"], json!([]));
    let release = &imported["release"];
    let id = release["id"].as_i64().unwrap();
    // The release, then its pseudo-release, then whether its new Artist
    // is one with a Discogs ID (#399).
    assert_eq!(
        fake.paths(),
        [
            format!("/ws/2/release/{SINGLE_COLLECTION}"),
            format!("/ws/2/release/{SINGLE_COLLECTION_LATIN}"),
            format!("/ws/2/artist/{UTADA}"),
        ]
    );

    assert_eq!(
        release["title"]["original"],
        "Utada Hikaru SINGLE COLLECTION VOL.2"
    );
    // jpn in Latn: ja-Latn.
    assert_eq!(
        variants(&release["title"]),
        [("ja-Latn", "Single Collection, Volume 2")]
    );
    assert_eq!(release["date"], "2010-11-24");
    assert_eq!(release["barcode"], "4988006225596");
    assert_eq!(release["label"], "EASTWORLD");
    assert_eq!(release["catalogue_number"], "TOCT-27027");
    assert_eq!(release["genre"], "j-pop");
    assert_eq!(
        release["media"][0]["disc_ids"],
        json!(["b..efRQcGdhnfjsDJvyX.tRAtdA-"])
    );

    // Kanji in the Original, romaji in the Variant, Track by Track.
    let megami = track(release, 2, 1);
    assert_eq!(megami["title"]["original"], "嵐の女神");
    assert_eq!(
        variants(&megami["title"]),
        [("ja-Latn", "Arashi no Megami")]
    );
    assert_eq!(
        variants(&track(release, 1, 12)["title"]),
        [("ja-Latn", "Dareka no Negai ga Kanau Koro")]
    );
    // Differing only in case is still a Variant.
    assert_eq!(
        variants(&track(release, 1, 3)["title"]),
        [("ja-Latn", "Heart Station")]
    );
    // The same in both: no Variant.
    assert_eq!(track(release, 1, 1)["title"]["variants"], json!([]));

    // The Artist's name, with Variants from its aliases.
    let artist_id = &release["artist_credit"]["entries"][0]["artist"]["id"];
    let artist = browser.get(&format!("/api/artists/{artist_id}")).await.body;
    assert_eq!(artist["musicbrainz_id"], UTADA);
    assert_eq!(artist["name"]["original"], "宇多田ヒカル");
    assert_eq!(artist["sort_name"], "Utada, Hikaru");
    assert_eq!(
        variants(&artist["name"]),
        [
            ("en", "Hikaru Utada"),
            ("en-PH", "Utada Hikaru"),
            ("lt", "Hikaru Utada"),
            ("zh-Hans", "宇多田光"),
        ]
    );

    // Someone who reads romaji sees it.
    let response = browser
        .patch(
            "/api/me/preferences",
            json!({"display_variants": ["ja-Latn", "*-Latn"]}),
        )
        .await;
    assert_ok(&response);
    let shown = browser.get(&format!("/api/releases/{id}")).await.body;
    assert_eq!(
        track(&shown, 2, 1)["title"]["display"],
        json!({"value": "Arashi no Megami", "tag": "ja-Latn"})
    );
    assert_eq!(shown["artist_credit"]["display"], "Hikaru Utada");

    // Both documents are snapshots, and the Variants were pulled from the
    // pseudo-release's.
    let snapshots = browser.get(&format!("/api/releases/{id}/snapshots")).await;
    let snapshots = snapshots.body["snapshots"].as_array().unwrap().clone();
    assert_eq!(snapshots.len(), 2);
    let snapshot_of = |external_id: &str| {
        snapshots
            .iter()
            .find(|snapshot| snapshot["external_id"] == external_id)
            .unwrap()["id"]
            .clone()
    };
    let diff = browser
        .get(&format!("/api/releases/{id}/pull/musicbrainz"))
        .await;
    assert_ok(&diff);
    let diff = diff.body;
    assert_eq!(differing(&diff), Vec::<&str>::new());
    assert_eq!(diff["snapshot"]["id"], snapshot_of(SINGLE_COLLECTION));
    assert_eq!(diff["related_snapshots"].as_array().unwrap().len(), 1);
    assert_eq!(
        diff["related_snapshots"][0]["id"],
        snapshot_of(SINGLE_COLLECTION_LATIN)
    );
    for name in ["title_variants", "tracklist_variants"] {
        assert_eq!(
            field(&diff, name)["pulled"]["related_snapshot_ids"],
            json!([snapshot_of(SINGLE_COLLECTION_LATIN)]),
            "{name}"
        );
    }
    assert_eq!(
        field(&diff, "title")["pulled"]["related_snapshot_ids"],
        json!([])
    );
    assert_eq!(
        variants(&diff["upstream"]["tracklist"][1]["tracks"][0]["title"]),
        [("ja-Latn", "Arashi no Megami")]
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn artists_are_matched_by_their_musicbrainz_id(pool: PgPool) {
    let (_fake, mut browser) = setup(&pool).await;
    // An Artist someone made by hand, linked to MusicBrainz.
    let utada = browser
        .post(
            "/api/artists",
            Some(json!({
                "name": {"original": "Utada Hikaru"},
                "musicbrainz_id": UTADA,
            })),
        )
        .await;
    assert_eq!(utada.status, StatusCode::CREATED, "{:?}", utada.body);

    let release = import(&mut browser, SINGLE_COLLECTION).await["release"].clone();
    let entry = &release["artist_credit"]["entries"][0];
    assert_eq!(entry["artist"]["id"], utada.body["id"]);
    // MusicBrainz's name is printed in the credit, since it isn't the
    // Artist's.
    assert_eq!(entry["credited_name"]["original"], "宇多田ヒカル");
    // The Artist is the Artist's own: nothing of MusicBrainz's is added.
    let artist = browser
        .get(&format!("/api/artists/{}", utada.body["id"]))
        .await
        .body;
    assert_eq!(artist["name"], utada.body["name"]);

    // A release by another artist makes a new Artist, once.
    let wall = import(&mut browser, THE_WALL).await["release"].clone();
    let pink_floyd = &wall["artist_credit"]["entries"][0]["artist"]["id"];
    assert_ne!(*pink_floyd, utada.body["id"]);
    let artists: i64 = sqlx::query_scalar("SELECT count(*) FROM artists")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(artists, 2);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_field_is_pulled_again_on_its_own(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    let release = import(&mut browser, SINGLE_COLLECTION).await["release"].clone();
    let id = release["id"].as_i64().unwrap();
    let ids_before = track_ids(&release);
    let url = format!("/api/releases/{id}/pull/musicbrainz");

    // Edit the title's Original and add an English Variant, the label, a
    // Track's length and another's romaji, and give the first Medium
    // another disc ID.
    let mut edit = input(&release);
    edit["title"] = json!({
        "original": "SINGLE COLLECTION VOL.2",
        "variants": [
            {"tag": "en", "value": "Single Collection Vol. 2"},
            {"tag": "ja-Latn", "value": "Single Collection, Volume 2"},
        ],
    });
    edit["labels"][0]["label"] = json!("Toshiba EMI");
    edit["media"][0]["tracks"][1]["length_ms"] = json!(1000);
    edit["media"][1]["tracks"][0]["title"]["variants"] =
        json!([{"tag": "ja-Latn", "value": "Arashi No Megami"}]);
    edit["media"][0]["disc_ids"] = json!(["aaaaaaaaaaaaaaaaaaaaaaaaaaa-"]);
    let edited = browser.put(&format!("/api/releases/{id}"), edit).await;
    assert_ok(&edited);

    fake.clear_requests();
    let diff = browser.get(&url).await;
    assert_ok(&diff);
    assert!(fake.requests().is_empty(), "the diff reads the snapshots");
    let diff = diff.body;
    // The English Variant isn't MusicBrainz's, and the ja-Latn one is the
    // same: the title's Variants don't differ.
    assert_eq!(
        differing(&diff),
        [
            "title",
            "label",
            "labels",
            "tracklist",
            "tracklist_variants"
        ]
    );
    let snapshot_id = diff["snapshot"]["id"].clone();
    // A local edit doesn't change where a field was pulled from.
    assert_eq!(field(&diff, "label")["pulled"]["snapshot_id"], snapshot_id);
    assert_eq!(field(&diff, "label")["changed_upstream"], false);

    // The title alone: its Original comes back, its Variants stay, and the
    // label stays edited.
    let since = support::newest_change_set(&mut browser).await;
    let pulled = browser
        .post(
            &url,
            Some(json!({"fields": ["title"], "snapshot_id": snapshot_id})),
        )
        .await;
    assert_ok(&pulled);
    // A Pull is a system run of its own in the history (#540).
    let sets = support::change_sets_since(&mut browser, since).await;
    assert_eq!(sets.len(), 1, "{sets:?}");
    assert_eq!(sets[0]["run"], "pull");
    assert_eq!(sets[0]["via"], "web");
    assert_eq!(sets[0]["changes"][0]["object"], "release");
    assert_eq!(
        differing(&pulled.body),
        ["label", "labels", "tracklist", "tracklist_variants"]
    );
    let after = browser.get(&format!("/api/releases/{id}")).await.body;
    assert_eq!(
        after["title"]["original"],
        "Utada Hikaru SINGLE COLLECTION VOL.2"
    );
    assert_eq!(
        variants(&after["title"]),
        [
            ("en", "Single Collection Vol. 2"),
            ("ja-Latn", "Single Collection, Volume 2"),
        ]
    );
    assert_eq!(after["label"], "Toshiba EMI");

    // The Tracks' Variants alone: the romaji comes back, the length stays
    // edited.
    let pulled = browser
        .post(&url, Some(json!({"fields": ["tracklist_variants"]})))
        .await;
    assert_ok(&pulled);
    assert_eq!(differing(&pulled.body), ["label", "labels", "tracklist"]);
    let after = browser.get(&format!("/api/releases/{id}")).await.body;
    assert_eq!(
        variants(&track(&after, 2, 1)["title"]),
        [("ja-Latn", "Arashi no Megami")]
    );
    assert_eq!(track(&after, 1, 2)["length_ms"], 1000);
    assert_eq!(track_ids(&after), ids_before);

    // The tracklist: the length comes back, every Track keeps its id and
    // Variants, and the Medium keeps its own disc ID beside MusicBrainz's.
    let pulled = browser
        .post(&url, Some(json!({"fields": ["tracklist"]})))
        .await;
    assert_ok(&pulled);
    assert_eq!(differing(&pulled.body), ["label", "labels"]);
    let after = browser.get(&format!("/api/releases/{id}")).await.body;
    assert_eq!(track(&after, 1, 2)["length_ms"], 315_720);
    assert_eq!(track_ids(&after), ids_before);
    assert_eq!(
        variants(&track(&after, 2, 1)["title"]),
        [("ja-Latn", "Arashi no Megami")]
    );
    assert_eq!(
        after["media"][0]["disc_ids"],
        json!([
            "aaaaaaaaaaaaaaaaaaaaaaaaaaa-",
            "b..efRQcGdhnfjsDJvyX.tRAtdA-"
        ])
    );
    assert_eq!(after["label"], "Toshiba EMI");
    // Nothing was fetched for any of it.
    assert!(fake.requests().is_empty());
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_diff_shows_what_changed_upstream(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    let release = import(&mut browser, SINGLE_COLLECTION).await["release"].clone();
    let id = release["id"].as_i64().unwrap();
    let url = format!("/api/releases/{id}/pull/musicbrainz");
    let first = browser.get(&url).await.body;

    // MusicBrainz corrects the barcode, and the pseudo-release a romaji
    // title.
    let mut changed = fixture(&format!("release-{SINGLE_COLLECTION}.json"));
    changed["barcode"] = json!("4988006225597");
    fake.serve(&format!("/ws/2/release/{SINGLE_COLLECTION}"), changed);
    let mut pseudo = fixture(&format!("release-{SINGLE_COLLECTION_LATIN}.json"));
    pseudo["media"][1]["tracks"][0]["title"] = json!("Arashi no Megami (Goddess of the Storm)");
    fake.serve(&format!("/ws/2/release/{SINGLE_COLLECTION_LATIN}"), pseudo);
    let refreshed = browser
        .post(
            &format!("/api/releases/{id}/snapshots"),
            Some(json!({"source": "musicbrainz"})),
        )
        .await;
    assert_ok(&refreshed);
    assert_eq!(refreshed.body["snapshots"].as_array().unwrap().len(), 4);

    let diff = browser.get(&url).await;
    assert_ok(&diff);
    let diff = diff.body;
    assert_ne!(diff["snapshot"]["id"], first["snapshot"]["id"]);
    assert_ne!(
        diff["related_snapshots"][0]["id"],
        first["related_snapshots"][0]["id"]
    );
    assert_eq!(differing(&diff), ["barcode", "tracklist_variants"]);
    assert_eq!(field(&diff, "barcode")["changed_upstream"], true);
    assert_eq!(field(&diff, "tracklist_variants")["changed_upstream"], true);
    for unchanged in ["title", "title_variants", "tracklist", "genre"] {
        assert_eq!(
            field(&diff, unchanged)["changed_upstream"],
            false,
            "{unchanged}"
        );
    }
    assert_eq!(diff["upstream"]["barcode"], "4988006225597");

    // The older snapshot can still be compared with.
    let old = browser
        .get(&format!("{url}?snapshot_id={}", first["snapshot"]["id"]))
        .await;
    assert_ok(&old);
    assert_eq!(old.body["snapshot"]["latest"], false);
    assert_eq!(field(&old.body, "barcode")["differs"], false);

    // Pulling the Variants records the pseudo-release's new snapshot.
    let pulled = browser
        .post(&url, Some(json!({"fields": ["tracklist_variants"]})))
        .await;
    assert_ok(&pulled);
    let entry = field(&pulled.body, "tracklist_variants");
    assert_eq!(entry["differs"], false);
    assert_eq!(entry["changed_upstream"], false);
    assert_eq!(
        entry["pulled"]["related_snapshot_ids"],
        json!([diff["related_snapshots"][0]["id"]])
    );
    assert_eq!(field(&pulled.body, "barcode")["changed_upstream"], true);
    let after = browser.get(&format!("/api/releases/{id}")).await.body;
    assert_eq!(
        variants(&track(&after, 2, 1)["title"]),
        [("ja-Latn", "Arashi no Megami (Goddess of the Storm)")]
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_release_linked_by_hand_is_compared_with_what_musicbrainz_says(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    let id = linked_release(&mut browser, SINGLE_COLLECTION).await;
    let url = format!("/api/releases/{id}/pull/musicbrainz");

    // Looking the release up keeps its document, but not its
    // pseudo-release's: the diff says the Variants are missing.
    browser
        .get(&format!("/api/musicbrainz/releases/{SINGLE_COLLECTION}"))
        .await;
    fake.clear_requests();
    let diff = browser.get(&url).await;
    assert_ok(&diff);
    assert!(fake.requests().is_empty());
    let warnings = diff.body["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0]
            .as_str()
            .unwrap()
            .contains(SINGLE_COLLECTION_LATIN),
        "{warnings:?}"
    );
    assert_eq!(diff.body["related_snapshots"], json!([]));
    assert_eq!(diff.body["upstream"]["title"]["variants"], json!([]));

    // Fetching the snapshots brings it.
    browser
        .post(
            &format!("/api/releases/{id}/snapshots"),
            Some(json!({"source": "musicbrainz"})),
        )
        .await;
    let diff = browser.get(&url).await;
    assert_ok(&diff);
    let diff = diff.body;
    // The Release has no Media for the Tracks' Variants yet.
    assert_eq!(
        diff["warnings"],
        json!([
            "MusicBrainz's medium 1 has Variants, but the Release has no Medium 1: pull the \
             tracklist for them",
            "MusicBrainz's medium 2 has Variants, but the Release has no Medium 2: pull the \
             tracklist for them",
        ])
    );
    for entry in diff["fields"].as_array().unwrap() {
        assert_eq!(entry["pulled"], Value::Null, "{entry}");
        assert_eq!(entry["changed_upstream"], Value::Null, "{entry}");
    }
    // The Release made by hand has no Media and no Variants.
    assert_eq!(
        differing(&diff),
        [
            "title_variants",
            "artist_credit",
            "date",
            "label",
            "catalogue_number",
            "labels",
            "barcode",
            "country",
            "genre",
            "genres",
            "release_type",
            "status",
            "original_date",
            "tracklist",
        ]
    );
    assert_eq!(diff["upstream"]["release_type"], "compilation");
    // The credit names the Artist made by hand, unlinked: pulling it makes
    // MusicBrainz's.
    assert_eq!(
        diff["upstream"]["artist_credit"]["entries"][0]["artist_id"],
        Value::Null
    );

    // Pulling everything fills it in, Variants included.
    let pulled = browser.post(&url, Some(json!({"fields": "all"}))).await;
    assert_ok(&pulled);
    assert_eq!(differing(&pulled.body), Vec::<&str>::new());
    assert_eq!(pulled.body["warnings"], json!([]));
    let after = browser.get(&format!("/api/releases/{id}")).await.body;
    assert_eq!(after["media"].as_array().unwrap().len(), 2);
    assert_eq!(
        variants(&track(&after, 2, 1)["title"]),
        [("ja-Latn", "Arashi no Megami")]
    );
    assert_eq!(
        variants(&after["title"]),
        [("ja-Latn", "Single Collection, Volume 2")]
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_pseudo_release_isnt_a_release_of_its_own(pool: PgPool) {
    let (_fake, mut browser) = setup(&pool).await;
    let response = browser
        .post(
            "/api/releases/import",
            Some(json!({"source": "musicbrainz", "external_id": SINGLE_COLLECTION_LATIN})),
        )
        .await;
    assert_error(&response, StatusCode::BAD_REQUEST, "bad_request");
    assert!(
        response.body["message"]
            .as_str()
            .unwrap()
            .contains(SINGLE_COLLECTION),
        "{:?}",
        response.body
    );
    let response = browser
        .post(
            "/api/releases/import",
            Some(json!({"source": "musicbrainz", "external_id": "not-an-mbid"})),
        )
        .await;
    assert_error(&response, StatusCode::BAD_REQUEST, "bad_request");
    let response = browser
        .post(
            "/api/releases/import",
            Some(json!({
                "source": "musicbrainz",
                "external_id": "00000000-0000-0000-0000-000000000000",
            })),
        )
        .await;
    assert_error(&response, StatusCode::NOT_FOUND, "not_found");
    let releases: i64 = sqlx::query_scalar("SELECT count(*) FROM releases")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(releases, 0);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_tracklist_of_its_own_gets_its_variants_on_the_right_tracks(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    let release = import(&mut browser, SINGLE_COLLECTION).await["release"].clone();
    let id = release["id"].as_i64().unwrap();
    let url = format!("/api/releases/{id}/pull/musicbrainz");

    // A tracklist that isn't MusicBrainz's any more: no Variants, the
    // second Medium's first Track moved to the end and a bonus Track in
    // second place, one Track retitled by hand, and an English Variant of
    // another typed in.
    let mut edit = input(&release);
    for medium in edit["media"].as_array_mut().unwrap() {
        for track in medium["tracks"].as_array_mut().unwrap() {
            track["title"]["variants"] = json!([]);
        }
    }
    edit["media"][0]["tracks"][11]["title"]["original"] = json!("誰かの願い (edit)");
    edit["media"][0]["tracks"][6]["title"]["variants"] =
        json!([{"tag": "en", "value": "I Am a Bear"}]);
    let second = edit["media"][1]["tracks"].as_array_mut().unwrap();
    let megami = second.remove(0);
    second.push(megami);
    second.insert(
        1,
        json!({"number": "B", "title": {"original": "Bonus"}, "position": 0}),
    );
    for (track, position) in second.iter_mut().zip(1..) {
        track["position"] = json!(position);
    }
    let edited = browser.put(&format!("/api/releases/{id}"), edit).await;
    assert_ok(&edited);
    assert_eq!(
        titles_of(&edited.body["media"][1]),
        [
            "Show Me Love (Not A Dream)",
            "Bonus",
            "Goodbye Happiness",
            "Hymne à l'amour 〜愛のアンセム〜",
            "Can't Wait 'Til Christmas",
            "嵐の女神",
        ]
    );

    let diff = browser.get(&url).await;
    assert_ok(&diff);
    assert!(differing(&diff.body).contains(&"tracklist_variants"));
    assert_eq!(
        diff.body["warnings"],
        json!(["Medium 2: Tracks 2 match none of MusicBrainz's, so they get no Variants"])
    );

    let pulled = browser
        .post(&url, Some(json!({"fields": ["tracklist_variants"]})))
        .await;
    assert_ok(&pulled);
    assert!(!differing(&pulled.body).contains(&"tracklist_variants"));
    let after = browser.get(&format!("/api/releases/{id}")).await.body;
    // Found by title wherever it went.
    assert_eq!(
        variants(&track(&after, 2, 6)["title"]),
        [("ja-Latn", "Arashi no Megami")]
    );
    assert_eq!(
        variants(&track(&after, 2, 4)["title"]),
        [("ja-Latn", "Hymne à l'amour – Ai no Anthem –")]
    );
    // Nothing for the bonus Track, nor the one now in Arashi's place.
    assert_eq!(track(&after, 2, 1)["title"]["variants"], json!([]));
    assert_eq!(track(&after, 2, 2)["title"]["variants"], json!([]));
    // Retitled, but in place and as long.
    assert_eq!(
        variants(&track(&after, 1, 12)["title"]),
        [("ja-Latn", "Dareka no Negai ga Kanau Koro")]
    );
    // A Variant typed in stays beside MusicBrainz's.
    assert_eq!(
        variants(&track(&after, 1, 7)["title"]),
        [("en", "I Am a Bear"), ("ja-Latn", "Boku wa Kuma")]
    );
    // The release, its pseudo-release and its Artist's links (#399).
    assert!(fake.requests().len() == 3, "nothing more was fetched");
}

fn titles_of(medium: &Value) -> Vec<&str> {
    medium["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|track| track["title"]["original"].as_str().unwrap())
        .collect()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn pseudo_release_tracks_are_matched_by_their_recordings(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    // A pseudo-release with its second medium in reverse and without
    // ぼくはくま.
    let mut pseudo = fixture(&format!("release-{SINGLE_COLLECTION_LATIN}.json"));
    let first = pseudo["media"][0]["tracks"].as_array_mut().unwrap();
    first.remove(6);
    for (track, position) in first.iter_mut().zip(1..) {
        track["position"] = json!(position);
    }
    let second = pseudo["media"][1]["tracks"].as_array_mut().unwrap();
    second.reverse();
    for (track, position) in second.iter_mut().zip(1..) {
        track["position"] = json!(position);
    }
    fake.serve(&format!("/ws/2/release/{SINGLE_COLLECTION_LATIN}"), pseudo);

    let imported = import(&mut browser, SINGLE_COLLECTION).await;
    let release = &imported["release"];
    assert_eq!(
        variants(&track(release, 2, 1)["title"]),
        [("ja-Latn", "Arashi no Megami")]
    );
    assert_eq!(
        variants(&track(release, 2, 4)["title"]),
        [("ja-Latn", "Hymne à l'amour – Ai no Anthem –")]
    );
    assert_eq!(
        variants(&track(release, 1, 12)["title"]),
        [("ja-Latn", "Dareka no Negai ga Kanau Koro")]
    );
    assert_eq!(track(release, 1, 7)["title"]["variants"], json!([]));
    assert_eq!(
        imported["warnings"],
        json!([format!(
            "MusicBrainz pseudo-release {SINGLE_COLLECTION_LATIN} (ja-Latn): the release's \
             tracks 1.7 match none of its tracks, so they have no ja-Latn Variants (tracks are \
             medium.track)"
        )])
    );
}

// --- Variants offered for Artists ---

/// The offers' `(tag, value)`s.
fn offered(offers: &Value) -> Vec<(&str, &str)> {
    offers["offers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|offer| {
            (
                offer["tag"].as_str().unwrap(),
                offer["value"].as_str().unwrap(),
            )
        })
        .collect()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_artist_is_offered_variants_from_its_aliases(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    // An Artist made by hand: its English name is MusicBrainz's, its en-PH
    // one isn't.
    let artist = browser
        .post(
            "/api/artists",
            Some(json!({
                "name": {"original": "宇多田ヒカル", "variants": [
                    {"tag": "en", "value": "Hikaru Utada"},
                    {"tag": "en-PH", "value": "Utada, Hikaru"},
                ]},
                "musicbrainz_id": UTADA,
            })),
        )
        .await;
    assert_eq!(artist.status, StatusCode::CREATED, "{:?}", artist.body);
    let id = artist.body["id"].as_i64().unwrap();

    let offers = browser
        .get(&format!("/api/artists/{id}/variant-offers"))
        .await;
    assert_ok(&offers);
    let offers = offers.body;
    assert_eq!(offers["musicbrainz_id"], UTADA);
    assert_eq!(offers["warnings"], json!([]));
    // One per tag, the locale's primary one where there is one; not the
    // legal names or search hints.
    assert_eq!(
        offers["offers"],
        json!([
            {"tag": "en-PH", "value": "Utada Hikaru", "primary": true, "current": "Utada, Hikaru"},
            {"tag": "ko", "value": "우타다히카루", "primary": false, "current": null},
            {"tag": "lt", "value": "Hikaru Utada", "primary": true, "current": null},
            {"tag": "zh-Hans", "value": "宇多田光", "primary": true, "current": null},
            {"tag": "zh-Hant-TW", "value": "宇多田光", "primary": false, "current": null},
        ])
    );
    // What the Artist has already.
    assert_eq!(
        offers["skipped"],
        json!([
            {"tag": "en", "value": "Hikaru Utada", "reason": "present"},
            {"tag": "ja", "value": "宇多田ヒカル", "reason": "original"},
        ])
    );
    let request = fake.requests().pop().unwrap();
    assert_eq!(request.path, format!("/ws/2/artist/{UTADA}"));
    assert_eq!(request.query["inc"], "aliases");
    assert_eq!(
        request.user_agent,
        format!("Discurator/{VERSION} ( {CONTACT} )")
    );
    // Nothing changed.
    let unchanged = browser.get(&format!("/api/artists/{id}")).await.body;
    assert_eq!(unchanged["name"], artist.body["name"]);

    // Accepting two: the en-PH one replaces the Artist's, the rest stay.
    let accept: Vec<Value> = [&offers["offers"][0], &offers["offers"][3]]
        .iter()
        .map(|offer| json!({"tag": offer["tag"], "value": offer["value"]}))
        .collect();
    let accepted = browser
        .post(
            &format!("/api/artists/{id}/variants"),
            Some(json!({"variants": accept})),
        )
        .await;
    assert_ok(&accepted);
    assert_eq!(
        variants(&accepted.body["name"]),
        [
            ("en", "Hikaru Utada"),
            ("en-PH", "Utada Hikaru"),
            ("zh-Hans", "宇多田光"),
        ]
    );
    assert_eq!(accepted.body["name"]["original"], "宇多田ヒカル");
    assert_eq!(accepted.body["musicbrainz_id"], UTADA);
    let offers = browser
        .get(&format!("/api/artists/{id}/variant-offers"))
        .await
        .body;
    assert_eq!(
        offered(&offers),
        [
            ("ko", "우타다히카루"),
            ("lt", "Hikaru Utada"),
            ("zh-Hant-TW", "宇多田光")
        ]
    );
    assert_eq!(offers["skipped"].as_array().unwrap().len(), 4);

    // A Variant typed in, in any spelling of its tag.
    let typed = browser
        .post(
            &format!("/api/artists/{id}/variants"),
            Some(json!({"variants": [{"tag": "JA-latn", "value": " Utada Hikaru "}]})),
        )
        .await;
    assert_ok(&typed);
    assert!(variants(&typed.body["name"]).contains(&("ja-Latn", "Utada Hikaru")));
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn variant_offers_need_a_linked_artist_and_variants_are_checked(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    let unlinked = browser
        .post("/api/artists", Some(json!({"name": {"original": "Kim"}})))
        .await
        .body["id"]
        .as_i64()
        .unwrap();
    let response = browser
        .get(&format!("/api/artists/{unlinked}/variant-offers"))
        .await;
    assert_error(&response, StatusCode::CONFLICT, "conflict");
    let response = browser.get("/api/artists/999999/variant-offers").await;
    assert_error(&response, StatusCode::NOT_FOUND, "not_found");
    assert!(fake.requests().is_empty());

    // Linked to an artist MusicBrainz doesn't have.
    let gone = browser
        .post(
            "/api/artists",
            Some(json!({
                "name": {"original": "Gone"},
                "musicbrainz_id": "00000000-0000-0000-0000-000000000000",
            })),
        )
        .await
        .body["id"]
        .as_i64()
        .unwrap();
    let response = browser
        .get(&format!("/api/artists/{gone}/variant-offers"))
        .await;
    assert_error(&response, StatusCode::CONFLICT, "conflict");
    assert!(
        response.body["message"]
            .as_str()
            .unwrap()
            .contains("00000000-0000-0000-0000-000000000000")
    );

    // Merged into another: offered from that one, with a warning.
    let merged = "11111111-1111-1111-1111-111111111111";
    let mut document = fixture(&format!("artist-{UTADA}.json"));
    document["id"] = json!(UTADA);
    fake.serve(&format!("/ws/2/artist/{merged}"), document);
    let old = browser
        .post(
            "/api/artists",
            Some(json!({"name": {"original": "宇多田ヒカル"}, "musicbrainz_id": merged})),
        )
        .await
        .body["id"]
        .as_i64()
        .unwrap();
    let offers = browser
        .get(&format!("/api/artists/{old}/variant-offers"))
        .await;
    assert_ok(&offers);
    assert_eq!(offers.body["musicbrainz_id"], merged);
    let warnings = offers.body["warnings"].as_array().unwrap();
    assert!(
        warnings.len() == 1 && warnings[0].as_str().unwrap().contains(UTADA),
        "{warnings:?}"
    );

    let url = format!("/api/artists/{unlinked}/variants");
    for body in [
        json!({"variants": []}),
        json!({"variants": [{"tag": "ja-Latn", "value": "A"}, {"tag": "ja-latn", "value": "B"}]}),
        json!({"variants": [{"tag": "jp", "value": "A"}]}),
        json!({"variants": [{"tag": "ja-Latn", "value": "  "}]}),
        json!({"variants": [{"tag": "ja-Latn", "value": "A"}], "original": "B"}),
    ] {
        let response = browser.post(&url, Some(body)).await;
        assert_error(&response, StatusCode::BAD_REQUEST, "bad_request");
    }
    let response = browser
        .post(
            "/api/artists/999999/variants",
            Some(json!({"variants": [{"tag": "ja-Latn", "value": "A"}]})),
        )
        .await;
    assert_error(&response, StatusCode::NOT_FOUND, "not_found");
    let kim = browser.get(&format!("/api/artists/{unlinked}")).await.body;
    assert_eq!(kim["name"]["variants"], json!([]));
}

/// Against the real MusicBrainz: `cargo test -p discurator-server --test
/// musicbrainz -- --ignored`. Three requests.
#[tokio::test]
#[ignore = "reaches musicbrainz.org"]
async fn live_lookups_parse() {
    let client = MusicBrainz::new(Settings::new(
        discurator_server::musicbrainz::client::DEFAULT_BASE_URL,
        Some(CONTACT),
    ));
    let release = client
        .release(SINGLE_COLLECTION.parse().unwrap())
        .await
        .unwrap();
    let release = discurator_server::musicbrainz::Release::from(&release.parsed);
    assert_eq!(release.media.len(), 2);
    assert_eq!(release.pseudo_releases.len(), 1);
    let found = client.disc_id(THE_WALL_DISC_1, None).await.unwrap();
    assert!(found.releases.len() >= 4);
    let artist = client.artist(UTADA.parse().unwrap()).await.unwrap();
    let aliases = discurator_server::musicbrainz::mapping::alias_variants(&artist);
    assert!(
        aliases.iter().any(|alias| alias.tag.as_str() == "en"),
        "{aliases:?}"
    );
}

// --- Variants of credited names ---

/// An invented artist, credited on a Track beside 宇多田ヒカル.
const GUEST: &str = "00000000-0000-4000-8000-0000000000a1";

/// The single collection and its pseudo-release, served credited under
/// printed names: the release to "ウタダ" (romanised "Utada"), and Track
/// 1.2 to "ヒカル" ("Hikaru") & the guest under its own name.
fn serve_printed_names(fake: &FakeMusicBrainz) {
    let mut release = fixture(&format!("release-{SINGLE_COLLECTION}.json"));
    let mut pseudo = fixture(&format!("release-{SINGLE_COLLECTION_LATIN}.json"));
    release["artist-credit"][0]["name"] = json!("ウタダ");
    pseudo["artist-credit"][0]["name"] = json!("Utada");
    let utada = release["artist-credit"][0]["artist"].clone();
    let guest = json!({"id": GUEST, "name": "架空の人", "sort-name": "Kakuu no Hito"});
    let credit = |utada_as: &str, guest_as: &str| {
        json!([
            {"name": utada_as, "joinphrase": " & ", "artist": utada},
            {"name": guest_as, "joinphrase": "", "artist": guest},
        ])
    };
    let track = &mut release["media"][0]["tracks"][1];
    track["artist-credit"] = credit("ヒカル", "架空の人");
    let recording = track["recording"]["id"].clone();
    // The pseudo-release's track of the same recording, wherever it is.
    let theirs = pseudo["media"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .flat_map(|medium| medium["tracks"].as_array_mut().unwrap())
        .find(|track| track["recording"]["id"] == recording)
        .unwrap();
    theirs["artist-credit"] = credit("Hikaru", "Kakuu no Hito");
    fake.serve(&format!("/ws/2/release/{SINGLE_COLLECTION}"), release);
    fake.serve(&format!("/ws/2/release/{SINGLE_COLLECTION_LATIN}"), pseudo);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn credited_names_get_variants_from_the_pseudo_release(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    serve_printed_names(&fake);
    let imported = import(&mut browser, SINGLE_COLLECTION).await;
    assert_eq!(imported["warnings"], json!([]));
    let release = &imported["release"];

    let entry = &release["artist_credit"]["entries"][0];
    assert_eq!(entry["artist"]["name"]["original"], "宇多田ヒカル");
    assert_eq!(entry["credited_name"]["original"], "ウタダ");
    assert_eq!(variants(&entry["credited_name"]), [("ja-Latn", "Utada")]);

    let credit = &track(release, 1, 2)["artist_credit"];
    assert_eq!(credit["original"], "ヒカル & 架空の人");
    assert_eq!(
        variants(&credit["entries"][0]["credited_name"]),
        [("ja-Latn", "Hikaru")]
    );
    // Credited under its own name: its Variants are the Artist's.
    assert_eq!(credit["entries"][1]["credited_name"], Value::Null);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn credited_name_variants_are_pulled_with_the_title_and_tracklist_variants(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    let release = import(&mut browser, SINGLE_COLLECTION).await["release"].clone();
    let id = release["id"].as_i64().unwrap();
    let url = format!("/api/releases/{id}/pull/musicbrainz");

    // MusicBrainz now credits printed names.
    serve_printed_names(&fake);
    let refreshed = browser
        .post(
            &format!("/api/releases/{id}/snapshots"),
            Some(json!({"source": "musicbrainz"})),
        )
        .await;
    assert_ok(&refreshed);
    let diff = browser.get(&url).await;
    assert_ok(&diff);
    assert_eq!(differing(&diff.body), ["artist_credit", "tracklist"]);
    // The Variants are offered beside the names…
    let upstream = &diff.body["upstream"]["artist_credit"]["entries"][0];
    assert_eq!(variants(&upstream["credited_name"]), [("ja-Latn", "Utada")]);
    // …which the Release doesn't credit yet.
    assert_eq!(
        diff.body["warnings"],
        json!([
            "The Release's Artist credit doesn't credit \"ウタダ\" as MusicBrainz does, so their \
             Variants can't be pulled: pull the Artist credit first",
            "Medium 1: the Artist credits of Tracks 2 don't credit names as MusicBrainz's do, so \
             their Variants can't be pulled: pull the tracklist first",
        ])
    );

    // Pulling the credit and the tracklist takes the names, not their
    // Variants.
    let pulled = browser
        .post(
            &url,
            Some(json!({"fields": ["artist_credit", "tracklist"]})),
        )
        .await;
    assert_ok(&pulled);
    assert_eq!(
        differing(&pulled.body),
        ["title_variants", "tracklist_variants"]
    );
    assert_eq!(pulled.body["warnings"], json!([]));
    let after = browser.get(&format!("/api/releases/{id}")).await.body;
    let entry = &after["artist_credit"]["entries"][0];
    assert_eq!(entry["credited_name"]["original"], "ウタダ");
    assert_eq!(entry["credited_name"]["variants"], json!([]));

    // The Variant fields take them.
    let pulled = browser
        .post(
            &url,
            Some(json!({"fields": ["title_variants", "tracklist_variants"]})),
        )
        .await;
    assert_ok(&pulled);
    assert_eq!(differing(&pulled.body), Vec::<&str>::new());
    let after = browser.get(&format!("/api/releases/{id}")).await.body;
    assert_eq!(
        variants(&after["artist_credit"]["entries"][0]["credited_name"]),
        [("ja-Latn", "Utada")]
    );
    let credit = &track(&after, 1, 2)["artist_credit"];
    assert_eq!(
        variants(&credit["entries"][0]["credited_name"]),
        [("ja-Latn", "Hikaru")]
    );

    // Pulling the credit and the tracklist again keeps them, as a title
    // pull keeps the title's.
    let pulled = browser
        .post(
            &url,
            Some(json!({"fields": ["artist_credit", "tracklist"]})),
        )
        .await;
    assert_ok(&pulled);
    let again = browser.get(&format!("/api/releases/{id}")).await.body;
    assert_eq!(again["artist_credit"], after["artist_credit"]);
    assert_eq!(
        track(&again, 1, 2)["artist_credit"],
        track(&after, 1, 2)["artist_credit"]
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_credit_the_pseudo_release_doesnt_match_is_reported(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    let mut release = fixture(&format!("release-{SINGLE_COLLECTION}.json"));
    let mut pseudo = fixture(&format!("release-{SINGLE_COLLECTION_LATIN}.json"));
    release["artist-credit"][0]["name"] = json!("ウタダ");
    // The pseudo-release credits someone else.
    pseudo["artist-credit"] = json!([{
        "name": "Somebody",
        "joinphrase": "",
        "artist": {"id": GUEST, "name": "Somebody", "sort-name": "Somebody"},
    }]);
    fake.serve(&format!("/ws/2/release/{SINGLE_COLLECTION}"), release);
    fake.serve(&format!("/ws/2/release/{SINGLE_COLLECTION_LATIN}"), pseudo);

    let imported = import(&mut browser, SINGLE_COLLECTION).await;
    let entry = &imported["release"]["artist_credit"]["entries"][0];
    assert_eq!(entry["credited_name"]["original"], "ウタダ");
    assert_eq!(entry["credited_name"]["variants"], json!([]));
    assert_eq!(
        imported["warnings"],
        json!([format!(
            "MusicBrainz pseudo-release {SINGLE_COLLECTION_LATIN} (ja-Latn): its artist credits \
             don't credit the artists of ウタダ (the release), so those credited names get no \
             Variant from it"
        )])
    );
}

// --- MusicBrainz's IDs for release groups, recordings and tracks (#509) ---

const SINGLE_COLLECTION_GROUP: &str = "e09ca24c-eab1-4532-a78d-02f8014f1c81";
const THE_WALL_GROUP: &str = "f2026101-945b-3d05-9ef4-aa718fc3feef";

/// Each Track's `(recording, track)` MusicBrainz IDs, in order.
fn musicbrainz_ids(release: &Value) -> Vec<(Value, Value)> {
    release["media"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|medium| medium["tracks"].as_array().unwrap())
        .map(|track| {
            (
                track["musicbrainz_recording_id"].clone(),
                track["musicbrainz_track_id"].clone(),
            )
        })
        .collect()
}

/// The `(recording, track)` IDs of each track of the fixture `id`, in
/// order, as the document has them.
fn fixture_ids(id: &str) -> Vec<(Value, Value)> {
    let path = format!(
        "{}/tests/fixtures/musicbrainz/release-{id}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let document: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    document["media"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|medium| medium["tracks"].as_array().unwrap())
        .map(|track| (track["recording"]["id"].clone(), track["id"].clone()))
        .collect()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_release_from_musicbrainz_has_its_recording_track_and_release_group_ids(pool: PgPool) {
    let (_fake, mut browser) = setup(&pool).await;
    let release = import(&mut browser, SINGLE_COLLECTION).await["release"].clone();
    let id = release["id"].as_i64().unwrap();
    assert_eq!(
        release["musicbrainz_release_group_id"],
        SINGLE_COLLECTION_GROUP
    );
    // The release's own tracks', never its pseudo-release's.
    let ids = musicbrainz_ids(&release);
    assert_eq!(ids.len(), 18);
    assert_eq!(ids, fixture_ids(SINGLE_COLLECTION));
    assert_ne!(ids, fixture_ids(SINGLE_COLLECTION_LATIN));

    // A `PUT` takes a response back as it is, and its IDs can't be edited:
    // what it says of them is ignored.
    let url = format!("/api/releases/{id}");
    let mut body = input(&release);
    body["musicbrainz_release_group_id"] = json!(THE_WALL_GROUP);
    body["media"][0]["tracks"][0]["musicbrainz_recording_id"] = Value::Null;
    body["media"][0]["tracks"][1]["musicbrainz_track_id"] =
        json!("00000000-0000-0000-0000-000000000001");
    // A Track added by hand has none.
    let tracks = body["media"][1]["tracks"].as_array_mut().unwrap();
    tracks.push(json!({"position": 6, "title": {"original": "Bonus"}}));
    let saved = browser.put(&url, body).await;
    assert_ok(&saved);
    let saved = saved.body;
    assert_eq!(
        saved["musicbrainz_release_group_id"],
        SINGLE_COLLECTION_GROUP
    );
    let mut expected = fixture_ids(SINGLE_COLLECTION);
    expected.push((Value::Null, Value::Null));
    assert_eq!(musicbrainz_ids(&saved), expected);

    // Linked to another release, or to none, it has none until pulled.
    let mut body = input(&saved);
    body["musicbrainz_id"] = Value::Null;
    let unlinked = browser.put(&url, body).await;
    assert_ok(&unlinked);
    assert_eq!(unlinked.body["musicbrainz_release_group_id"], Value::Null);
    assert!(
        musicbrainz_ids(&unlinked.body)
            .iter()
            .all(|ids| *ids == (Value::Null, Value::Null))
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_pull_from_musicbrainz_sets_the_ids_by_position_and_undo_leaves_them(pool: PgPool) {
    let (_fake, mut browser) = setup(&pool).await;
    let id = linked_release(&mut browser, SINGLE_COLLECTION).await;
    let url = format!("/api/releases/{id}/pull/musicbrainz");

    // Any pull sets the release group's; a Release without Tracks has no
    // Track's to set.
    let pulled = browser.post(&url, Some(json!({"fields": ["date"]}))).await;
    assert_ok(&pulled);
    let release = browser.get(&format!("/api/releases/{id}")).await.body;
    assert_eq!(
        release["musicbrainz_release_group_id"],
        SINGLE_COLLECTION_GROUP
    );

    // The tracklist brings the Tracks, each with its track's IDs.
    let pulled = browser
        .post(&url, Some(json!({"fields": ["tracklist"]})))
        .await;
    assert_ok(&pulled);
    let release = browser.get(&format!("/api/releases/{id}")).await.body;
    assert_eq!(musicbrainz_ids(&release), fixture_ids(SINGLE_COLLECTION));

    // A Track with no counterpart keeps what it has (none, added by hand),
    // and the others are set again from their counterparts.
    let mut body = input(&release);
    body["media"][1]["tracks"]
        .as_array_mut()
        .unwrap()
        .push(json!({"position": 6, "title": {"original": "Bonus"}}));
    let saved = browser.put(&format!("/api/releases/{id}"), body).await;
    assert_ok(&saved);
    sqlx::query("UPDATE tracks SET musicbrainz_track_id = NULL")
        .execute(&pool)
        .await
        .unwrap();
    let pulled = browser.post(&url, Some(json!({"fields": ["label"]}))).await;
    assert_ok(&pulled);
    let release = browser.get(&format!("/api/releases/{id}")).await.body;
    let mut expected = fixture_ids(SINGLE_COLLECTION);
    expected.push((Value::Null, Value::Null));
    assert_eq!(musicbrainz_ids(&release), expected);

    // The history records them as changed fields, like the others.
    let history = browser.get(&format!("/api/history/release/{id}")).await;
    assert_ok(&history);
    let sets = history.body["change_sets"].as_array().unwrap();
    let first_pull = sets
        .last()
        .filter(|set| set["changes"][0]["action"] == "created");
    assert!(first_pull.is_some(), "{sets:?}");
    let date_pull = &sets[sets.len() - 2];
    let changed: Vec<&str> = date_pull["changes"][0]["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|field| field["field"].as_str().unwrap())
        .collect();
    assert!(
        changed.contains(&"musicbrainz_release_group_id"),
        "{changed:?}"
    );
    let label_pull = &sets[0];
    let track = track(&release, 1, 1)["id"].as_i64().unwrap();
    let field = label_pull["changes"][0]["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|field| field["field"] == format!("track:{track}"))
        .unwrap_or_else(|| panic!("{label_pull}"));
    assert_eq!(field["old"]["musicbrainz_track_id"], Value::Null);
    assert_eq!(
        field["new"]["musicbrainz_track_id"],
        fixture_ids(SINGLE_COLLECTION)[0].1
    );

    // Undoing a pull puts back what an edit can, and leaves the IDs: only
    // MusicBrainz sets them.
    let set = date_pull["id"].as_i64().unwrap();
    let preview = browser.get(&format!("/api/change-sets/{set}/undo")).await;
    assert_ok(&preview);
    let left_out = &preview.body["objects"][0]["left_out"];
    assert!(
        left_out
            .as_array()
            .unwrap()
            .iter()
            .any(|left| left["field"] == "musicbrainz_release_group_id"
                && left["reason"] == "not_undoable"),
        "{left_out}"
    );
    let set = label_pull["id"].as_i64().unwrap();
    let preview = browser.get(&format!("/api/change-sets/{set}/undo")).await;
    assert_ok(&preview);
    let object = &preview.body["objects"][0];
    let fields: Vec<&str> = object["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|field| field["field"].as_str().unwrap())
        .collect();
    assert_eq!(fields, ["labels"], "{object}");
    assert!(
        object["left_out"]
            .as_array()
            .unwrap()
            .iter()
            .all(|left| left["reason"] == "not_undoable"),
        "{object}"
    );
    let undone = browser
        .post(&format!("/api/change-sets/{set}/undo"), None)
        .await;
    assert_ok(&undone);
    let after = browser.get(&format!("/api/releases/{id}")).await.body;
    assert_eq!(after["label"], Value::Null);
    assert_eq!(musicbrainz_ids(&after), expected);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_migration_fills_in_the_ids_from_snapshots_that_line_up(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    let wall = import(&mut browser, THE_WALL).await["release"].clone();
    let collection = import(&mut browser, SINGLE_COLLECTION).await["release"].clone();
    // The second has a Track fewer than its release: it doesn't line up.
    let mut body = input(&collection);
    body["media"][1]["tracks"].as_array_mut().unwrap().pop();
    let url = format!("/api/releases/{}", collection["id"]);
    assert_ok(&browser.put(&url, body).await);
    // As every Release was before the migration.
    sqlx::query("UPDATE tracks SET musicbrainz_recording_id = NULL, musicbrainz_track_id = NULL")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE releases SET musicbrainz_release_group_id = NULL")
        .execute(&pool)
        .await
        .unwrap();

    fake.clear_requests();
    let mut tx = pool.begin().await.unwrap();
    // Its history function reads columns later migrations took away (#857):
    // define it unchecked, then put back the one there is now.
    let history: String =
        sqlx::query_scalar("SELECT pg_get_functiondef('history_releases'::regproc)")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    sqlx::raw_sql("SET LOCAL check_function_bodies = off")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!(
        "../migrations/20261123064733_musicbrainz_track_ids.sql"
    ))
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(history))
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert!(
        fake.requests().is_empty(),
        "nothing is asked of MusicBrainz"
    );

    let wall = browser
        .get(&format!("/api/releases/{}", wall["id"]))
        .await
        .body;
    assert_eq!(wall["musicbrainz_release_group_id"], THE_WALL_GROUP);
    assert_eq!(musicbrainz_ids(&wall), fixture_ids(THE_WALL));
    // The release group is the Release's whatever its tracklist; its
    // Tracks wait for their next pull.
    let collection = browser.get(&url).await.body;
    assert_eq!(
        collection["musicbrainz_release_group_id"],
        SINGLE_COLLECTION_GROUP
    );
    assert!(
        musicbrainz_ids(&collection)
            .iter()
            .all(|ids| *ids == (Value::Null, Value::Null))
    );
}

/// Background lookups give way to interactive ones (#695): one asked while
/// three wait goes at the next turn, and the background ones carry on
/// after it. On the paused clock, held still while requests are in flight
/// (see `support::clock`).
#[tokio::test(start_paused = true)]
async fn background_lookups_give_way_to_interactive_ones() {
    use support::clock::{advance_past, until};
    use tokio::time::Instant;

    let fake = FakeMusicBrainz::start().await;
    let interval = Duration::from_millis(200);
    let client = MusicBrainz::new(Settings {
        interval,
        retry_delay: Duration::from_millis(20),
        ..Settings::new(&fake.url, Some(CONTACT))
    });
    let lookup = |client: &MusicBrainz, mbid: &'static str| {
        let client = client.clone();
        tokio::spawn(async move {
            client.release(mbid.parse().unwrap()).await.unwrap();
        })
    };
    let began = Instant::now();
    let background = client.background();
    let mut tasks: Vec<_> = (0..4).map(|_| lookup(&background, THE_WALL)).collect();
    until("the first turn", || fake.requests().len() == 1).await;
    tasks.push(lookup(&client, SINGLE_COLLECTION));
    for turn in 1..5 {
        advance_past(began + turn * interval).await;
        until(&format!("turn {turn}"), || {
            fake.requests().len() > turn as usize
        })
        .await;
    }
    until("the responses", || {
        tasks.iter().all(|task| task.is_finished())
    })
    .await;
    for task in tasks {
        task.await.unwrap();
    }
    let wall = format!("/ws/2/release/{THE_WALL}");
    let single = format!("/ws/2/release/{SINGLE_COLLECTION}");
    assert_eq!(
        fake.paths(),
        [&wall, &single, &wall, &wall, &wall].map(String::as_str)
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_snapshot_is_deleted_unless_fields_were_pulled_from_it(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    let id = import(&mut browser, SINGLE_COLLECTION).await["release"]["id"]
        .as_i64()
        .unwrap();
    let list = format!("/api/releases/{id}/snapshots");
    let url = format!("/api/releases/{id}/pull/musicbrainz");
    let snapshots = browser.get(&list).await.body["snapshots"].clone();
    let of = |snapshots: &Value, external_id: &str| -> Vec<i64> {
        snapshots
            .as_array()
            .unwrap()
            .iter()
            .filter(|snapshot| snapshot["external_id"] == external_id)
            .map(|snapshot| snapshot["id"].as_i64().unwrap())
            .collect()
    };
    let first = of(&snapshots, SINGLE_COLLECTION)[0];
    let latin = of(&snapshots, SINGLE_COLLECTION_LATIN)[0];

    // Every field was pulled from them: they stay.
    let response = browser.delete(&format!("{list}/{first}")).await;
    assert_error(&response, StatusCode::CONFLICT, "conflict");
    assert_eq!(
        response.body["message"],
        "the Release's Artist credit, barcode, catalogue number, Comes with, country, date, \
         Formats, Genre, Genres, ISRCs, Label, Labels, Original date, Packaging, Release type, \
         Release status, title, title Variants, tracklist, tracklist Variants were last pulled \
         from this Snapshot: pull them from a newer one first"
    );
    let response = browser.delete(&format!("{list}/{latin}")).await;
    assert_error(&response, StatusCode::CONFLICT, "conflict");
    assert!(
        response.body["message"]
            .as_str()
            .unwrap()
            .starts_with("the Release's title Variants, tracklist Variants were"),
        "{:?}",
        response.body
    );

    // A newer one nothing was pulled from goes, newest as it is: the one
    // before is the newest again, and a pull still open on it is refused.
    let mut changed = fixture(&format!("release-{SINGLE_COLLECTION}.json"));
    changed["barcode"] = json!("4988006225597");
    fake.serve(&format!("/ws/2/release/{SINGLE_COLLECTION}"), changed);
    let refreshed = browser
        .post(&list, Some(json!({"source": "musicbrainz"})))
        .await;
    assert_ok(&refreshed);
    let newer = of(&refreshed.body["snapshots"], SINGLE_COLLECTION)[0];
    assert_ne!(newer, first);
    let diff = browser.get(&url).await.body;
    assert_eq!(diff["snapshot"]["id"], newer);
    let response = browser.delete(&format!("{list}/{newer}")).await;
    assert_eq!(
        response.status,
        StatusCode::NO_CONTENT,
        "{:?}",
        response.body
    );
    let after = browser.get(&list).await.body["snapshots"].clone();
    assert_eq!(of(&after, SINGLE_COLLECTION), [first]);
    assert_eq!(
        after
            .as_array()
            .unwrap()
            .iter()
            .find(|snapshot| snapshot["id"] == first)
            .unwrap()["latest"],
        true
    );
    let response = browser
        .post(
            &url,
            Some(json!({"fields": ["barcode"], "snapshot_id": newer})),
        )
        .await;
    assert_error(&response, StatusCode::CONFLICT, "conflict");
    assert_eq!(
        response.body["message"],
        format!("the Release has no Snapshot {newer}: it may have been deleted. Compare again")
    );
    assert_eq!(browser.get(&url).await.body["snapshot"]["id"], first);
    let response = browser.delete(&format!("{list}/{newer}")).await;
    assert_error(&response, StatusCode::NOT_FOUND, "not_found");

    // Once every field is pulled from a newer one, the first goes too.
    let refreshed = browser
        .post(&list, Some(json!({"source": "musicbrainz"})))
        .await;
    let newest = of(&refreshed.body["snapshots"], SINGLE_COLLECTION)[0];
    let pulled = browser
        .post(&url, Some(json!({"fields": "all", "snapshot_id": newest})))
        .await;
    assert_ok(&pulled);
    let response = browser.delete(&format!("{list}/{first}")).await;
    assert_eq!(
        response.status,
        StatusCode::NO_CONTENT,
        "{:?}",
        response.body
    );
    // The pseudo-release's was read by that pull again, so it stays.
    let response = browser.delete(&format!("{list}/{latin}")).await;
    assert_error(&response, StatusCode::CONFLICT, "conflict");

    // Another Release's snapshot, or none, isn't this one's.
    let other = linked_release(&mut browser, SINGLE_COLLECTION_LATIN).await;
    let response = browser
        .delete(&format!("/api/releases/{other}/snapshots/{newest}"))
        .await;
    assert_error(&response, StatusCode::NOT_FOUND, "not_found");
    let response = browser.delete("/api/releases/999999/snapshots/1").await;
    assert_error(&response, StatusCode::NOT_FOUND, "not_found");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn every_label_and_catalogue_number_is_imported_and_pulled(pool: PgPool) {
    let (_fake, mut browser) = setup(&pool).await;
    let release = import(&mut browser, SINGLE_COLLECTION).await["release"].clone();
    let both = json!([
        {"label": "EASTWORLD", "catalogue_number": "TOCT-27027"},
        {"label": "EASTWORLD", "catalogue_number": "TOCT-27028"},
    ]);
    assert_eq!(release["labels"], both);
    assert_eq!(release["catalogue_number"], "TOCT-27027");
    // Every genre by votes, the release group's when the release has none
    // (#858).
    assert_eq!(release["genres"], json!(["j-pop", "pop rock"]));
    let id = release["id"].as_i64().unwrap();
    let url = format!("/api/releases/{id}");
    let mut body = input(&release);
    body["labels"] = json!([]);
    assert_ok(&browser.put(&url, body).await);
    let diff = browser
        .get(&format!("/api/releases/{id}/pull/musicbrainz"))
        .await;
    assert_ok(&diff);
    assert_eq!(
        differing(&diff.body),
        ["label", "catalogue_number", "labels"]
    );
    let pulled = browser
        .post(
            &format!("/api/releases/{id}/pull/musicbrainz"),
            Some(json!({"fields": ["labels"]})),
        )
        .await;
    assert_ok(&pulled);
    assert_eq!(browser.get(&url).await.body["labels"], both);

    // The genres likewise, whole; `genre` alone is the first.
    let mut body = input(&browser.get(&url).await.body);
    body["genres"] = json!(["Mine", "Pop"]);
    assert_ok(&browser.put(&url, body).await);
    let pulled = browser
        .post(
            &format!("/api/releases/{id}/pull/musicbrainz"),
            Some(json!({"fields": ["genre"]})),
        )
        .await;
    assert_ok(&pulled);
    assert_eq!(
        browser.get(&url).await.body["genres"],
        json!(["j-pop", "Pop"])
    );
    assert_eq!(differing(&pulled.body), ["genres"]);
    let pulled = browser
        .post(
            &format!("/api/releases/{id}/pull/musicbrainz"),
            Some(json!({"fields": ["genres"]})),
        )
        .await;
    assert_ok(&pulled);
    assert_eq!(
        browser.get(&url).await.body["genres"],
        json!(["j-pop", "pop rock"])
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn packaging_status_and_original_date_are_pulled_from_musicbrainz(pool: PgPool) {
    let (_fake, mut browser) = setup(&pool).await;
    let release = import(&mut browser, THE_WALL).await["release"].clone();
    assert_eq!(release["packaging"], "jewel_case");
    assert_eq!(release["comes_with"], json!([]));
    assert_eq!(release["status"], "official");
    assert_eq!(release["original_date"], "1979-11-30");
    let id = release["id"].as_i64().unwrap();
    let url = format!("/api/releases/{id}");

    // A save that leaves them out keeps them, as a client from before 1.6
    // sends it.
    let mut body = input(&release);
    let object = body.as_object_mut().unwrap();
    for field in ["packaging", "comes_with", "status", "original_date"] {
        object.remove(field);
    }
    let saved = browser.put(&url, body.clone()).await;
    assert_ok(&saved);
    assert_eq!(saved.body["packaging"], "jewel_case");
    assert_eq!(saved.body["original_date"], "1979-11-30");
    // Edited, they differ from MusicBrainz's, and pull back.
    body["packaging"] = json!("digipak");
    body["comes_with"] = json!(["slipcase", "obi", "obi"]);
    body["status"] = Value::Null;
    body["original_date"] = json!("1980");
    let saved = browser.put(&url, body.clone()).await;
    assert_ok(&saved);
    assert_eq!(saved.body["comes_with"], json!(["obi", "slipcase"]));
    assert_eq!(saved.body["status"], Value::Null);
    let diff = browser
        .get(&format!("/api/releases/{id}/pull/musicbrainz"))
        .await;
    assert_ok(&diff);
    assert_eq!(
        differing(&diff.body),
        ["packaging", "comes_with", "status", "original_date"]
    );
    let pulled = browser
        .post(
            &format!("/api/releases/{id}/pull/musicbrainz"),
            Some(json!({"fields": ["packaging", "comes_with", "status", "original_date"]})),
        )
        .await;
    assert_ok(&pulled);
    assert_eq!(differing(&pulled.body), Vec::<&str>::new());
    let after = browser.get(&url).await.body;
    assert_eq!(after["packaging"], "jewel_case");
    assert_eq!(after["original_date"], "1979-11-30");

    // Undone, the pull leaves them as they were, the status none again.
    let history = browser.get(&format!("/api/history/release/{id}")).await;
    let set = history.body["change_sets"][0]["id"].as_i64().unwrap();
    let undone = browser
        .post(&format!("/api/change-sets/{set}/undo"), None)
        .await;
    assert_ok(&undone);
    let undone = browser.get(&url).await.body;
    assert_eq!(undone["packaging"], "digipak");
    assert_eq!(undone["status"], Value::Null);
    assert_eq!(undone["original_date"], "1980");
    let after = browser.get(&url).await.body;

    // An Original date is a date.
    let mut bad = input(&after);
    bad["original_date"] = json!("late 1979");
    assert_eq!(browser.put(&url, bad).await.status, StatusCode::BAD_REQUEST);
    let summary = browser.get("/api/releases").await.body["releases"][0].clone();
    assert_eq!(summary["packaging"], "digipak");
    assert_eq!(summary["comes_with"], json!(["obi", "slipcase"]));
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_refetched_release_pulls_isrcs_onto_its_tracks_by_position(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    // First fetched as every Snapshot from before #861 was: without ISRCs.
    let release = import(&mut browser, THE_WALL).await["release"].clone();
    assert_eq!(track(&release, 1, 1)["isrcs"], json!([]));
    let id = release["id"].as_i64().unwrap();
    let url = format!("/api/releases/{id}");
    let pull = format!("/api/releases/{id}/pull/musicbrainz");
    let diff = browser.get(&pull).await;
    assert_eq!(field(&diff.body, "isrcs")["differs"], false);

    // Fetched again, with them.
    let isrcs = fixture(&format!("release-{THE_WALL}-isrcs.json"));
    let first: Vec<String> = isrcs["media"][0]["tracks"][0]["recording"]["isrcs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|isrc| isrc.as_str().unwrap().to_owned())
        .collect();
    assert!(!first.is_empty());
    fake.serve(&format!("/ws/2/release/{THE_WALL}"), isrcs);
    let refreshed = browser
        .post(
            &format!("/api/releases/{id}/snapshots"),
            Some(json!({"source": "musicbrainz"})),
        )
        .await;
    assert_ok(&refreshed);
    assert!(
        fake.requests().iter().any(|request| request
            .query
            .get("inc")
            .is_some_and(|inc| inc.contains("isrcs"))),
        "MusicBrainz is asked for them"
    );
    let diff = browser.get(&pull).await;
    assert_ok(&diff);
    assert_eq!(differing(&diff.body), ["isrcs"]);
    let pulled = browser
        .post(&pull, Some(json!({"fields": ["isrcs"]})))
        .await;
    assert_ok(&pulled);
    assert_eq!(differing(&pulled.body), Vec::<&str>::new());
    let after = browser.get(&url).await.body;
    assert_eq!(track(&after, 1, 1)["isrcs"], json!(first));
    assert_eq!(track_ids(&after), track_ids(&release));

    // A save that leaves them out keeps them; one that sends them checks
    // them.
    let mut body = input(&after);
    for medium in body["media"].as_array_mut().unwrap() {
        for track in medium["tracks"].as_array_mut().unwrap() {
            track.as_object_mut().unwrap().remove("isrcs");
        }
    }
    let saved = browser.put(&url, body.clone()).await;
    assert_ok(&saved);
    assert_eq!(track(&saved.body, 1, 1)["isrcs"], json!(first));
    body["media"][0]["tracks"][0]["isrcs"] = json!(["gb-djq-79-00004", "GBDJQ7900004"]);
    let saved = browser.put(&url, body.clone()).await;
    assert_ok(&saved);
    assert_eq!(track(&saved.body, 1, 1)["isrcs"], json!(["GBDJQ7900004"]));
    body["media"][0]["tracks"][0]["isrcs"] = json!(["not an isrc"]);
    assert_eq!(
        browser.put(&url, body.clone()).await.status,
        StatusCode::BAD_REQUEST
    );

    // Where the Tracks aren't as many as MusicBrainz's, they aren't pulled,
    // and the diff says why.
    body["media"][0]["tracks"].as_array_mut().unwrap().pop();
    body["media"][0]["tracks"][0]["isrcs"] = json!([]);
    assert_ok(&browser.put(&url, body).await);
    let diff = browser.get(&pull).await;
    assert!(!differing(&diff.body).contains(&"isrcs"));
    assert!(
        diff.body["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|warning| warning.as_str().unwrap().contains("ISRCs aren't pulled")),
        "{}",
        diff.body["warnings"]
    );
    assert_ok(
        &browser
            .post(&pull, Some(json!({"fields": ["isrcs"]})))
            .await,
    );
    assert_eq!(
        track(&browser.get(&url).await.body, 1, 1)["isrcs"],
        json!([])
    );
}

/// A fake MusicBrainz serving the recorded fixtures, for a dev server to
/// be tried against without asking musicbrainz.org (`MusicBrainz` in
/// `docs/agents/rewrite/musicbrainz.md`). `FAKE_MUSICBRAINZ_PORT` picks its
/// port (8083 by default), and `FAKE_MUSICBRAINZ_ISRCS=1` serves The Wall
/// as recorded with its ISRCs (#861):
///
/// ```bash
/// FAKE_MUSICBRAINZ_PORT=8083 cargo test -p discurator-server --test integration musicbrainz::fake_musicbrainz_for_a_dev_server -- --ignored --exact --nocapture
/// ```
#[tokio::test]
#[ignore = "runs a fake MusicBrainz for a dev server until stopped"]
async fn fake_musicbrainz_for_a_dev_server() {
    let port = std::env::var("FAKE_MUSICBRAINZ_PORT")
        .ok()
        .and_then(|port| port.parse().ok())
        .unwrap_or(8083);
    let fake = FakeMusicBrainz::start_on(port).await;
    if std::env::var("FAKE_MUSICBRAINZ_ISRCS").is_ok_and(|value| value == "1") {
        fake.serve(
            &format!("/ws/2/release/{THE_WALL}"),
            fixture(&format!("release-{THE_WALL}-isrcs.json")),
        );
    }
    println!("DISCURATOR_MUSICBRAINZ_URL={}", fake.url);
    std::future::pending::<()>().await;
}

/// A save that links an Artist answers without waiting for the source
/// (#922): its Snapshot is fetched after, however slow the source is.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn linking_an_artist_doesnt_wait_for_musicbrainz(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    // Busy for every request: each lookup waits and retries.
    fake.busy_for(100, Some("5"));
    let started = std::time::Instant::now();
    let made = browser
        .post(
            "/api/artists",
            Some(json!({"name": {"original": "宇多田ヒカル"}, "musicbrainz_id": UTADA})),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "the save waited {:?}",
        started.elapsed()
    );
    // It is still asked, after.
    fake.wait_for(&format!("/ws/2/artist/{UTADA}")).await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn linking_an_artist_keeps_its_snapshot_and_its_details_are_edited(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    let made = browser
        .post(
            "/api/artists",
            Some(json!({"name": {"original": "宇多田ヒカル"}})),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    let id = made.body["id"].as_i64().unwrap();
    let url = format!("/api/artists/{id}");
    assert_eq!(made.body["artist_type"], Value::Null);
    let snapshots = format!("/api/artists/{id}/snapshots");
    assert_eq!(browser.get(&snapshots).await.body, json!({"snapshots": []}));

    // Linked, what MusicBrainz says of it is kept.
    fake.clear_requests();
    let linked = browser
        .put(
            &url,
            json!({"name": {"original": "宇多田ヒカル"}, "musicbrainz_id": UTADA}),
        )
        .await;
    assert_ok(&linked);
    // After the save (#922): the Snapshot, once it is kept.
    let mut kept = Value::Null;
    for _ in 0..500 {
        kept = browser.get(&snapshots).await.body["snapshots"].clone();
        if kept.as_array().is_some_and(|kept| !kept.is_empty()) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(fake.requests().len(), 1);
    assert_eq!(kept.as_array().unwrap().len(), 1, "{kept}");
    assert_eq!(kept[0]["source"], "musicbrainz");
    assert_eq!(kept[0]["external_id"], UTADA);
    let snapshot = browser.get(&format!("{snapshots}/{}", kept[0]["id"])).await;
    assert_eq!(
        snapshot.body["payload"],
        fixture(&format!("artist-{UTADA}.json"))
    );
    // Fetched again unchanged, only checked; the variant offers keep it too.
    let again = browser
        .post(&snapshots, Some(json!({"source": "musicbrainz"})))
        .await;
    assert_ok(&again);
    assert_eq!(again.body["snapshots"].as_array().unwrap().len(), 1);
    assert_ok(
        &browser
            .get(&format!("/api/artists/{id}/variant-offers"))
            .await,
    );
    assert_eq!(
        browser.get(&snapshots).await.body["snapshots"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    // Not linked to Discogs.
    let refused = browser
        .post(&snapshots, Some(json!({"source": "discogs"})))
        .await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{:?}", refused.body);

    // Its details, edited; a save that leaves them out keeps them.
    let saved = browser
        .put(
            &url,
            json!({
                "name": {"original": "宇多田ヒカル"},
                "musicbrainz_id": UTADA,
                "artist_type": "person",
                "area": "New York",
                "country": "jp",
                "begin_date": "1983-01-19",
                "disambiguation": "Japanese-American singer-songwriter",
            }),
        )
        .await;
    assert_ok(&saved);
    assert_eq!(saved.body["country"], "JP");
    assert_eq!(saved.body["begin_date"], "1983-01-19");
    let kept = browser
        .put(
            &url,
            json!({"name": {"original": "宇多田ヒカル"}, "musicbrainz_id": UTADA}),
        )
        .await;
    assert_ok(&kept);
    assert_eq!(kept.body["artist_type"], "person");
    assert_eq!(kept.body["area"], "New York");
    let cleared = browser
        .put(
            &url,
            json!({"name": {"original": "宇多田ヒカル"}, "musicbrainz_id": UTADA, "area": null}),
        )
        .await;
    assert_eq!(cleared.body["area"], Value::Null);
    assert_eq!(cleared.body["artist_type"], "person");
    let bad = browser
        .put(
            &url,
            json!({"name": {"original": "宇多田ヒカル"}, "end_date": "soon"}),
        )
        .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);

    // In the history, and undone.
    let history = browser.get(&format!("/api/history/artist/{id}")).await;
    let set = history.body["change_sets"][0]["id"].as_i64().unwrap();
    assert_ok(
        &browser
            .post(&format!("/api/change-sets/{set}/undo"), None)
            .await,
    );
    assert_eq!(browser.get(&url).await.body["area"], "New York");

    // A snapshot can go.
    let kept = browser.get(&snapshots).await.body["snapshots"][0]["id"].clone();
    let deleted = browser.delete(&format!("{snapshots}/{kept}")).await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT);
    assert_eq!(browser.get(&snapshots).await.body, json!({"snapshots": []}));
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_artist_pulls_its_type_area_and_dates_from_musicbrainz(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    let made = browser
        .post(
            "/api/artists",
            Some(json!({"name": {"original": "宇多田ヒカル"}, "musicbrainz_id": UTADA})),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    let id = made.body["id"].as_i64().unwrap();
    let url = format!("/api/artists/{id}");
    let pull = format!("/api/artists/{id}/pull");

    let diff = browser.get(&pull).await;
    assert_ok(&diff);
    let diff = diff.body;
    assert_eq!(diff["discogs"], Value::Null);
    assert_eq!(diff["musicbrainz"]["upstream"]["artist_type"], "person");
    assert_eq!(diff["musicbrainz"]["upstream"]["area"], "Japan");
    assert_eq!(diff["musicbrainz"]["upstream"]["country"], "JP");
    assert_eq!(diff["musicbrainz"]["upstream"]["begin_date"], "1983-01-19");
    assert_eq!(diff["musicbrainz"]["upstream"]["end_date"], Value::Null);
    let field = |diff: &Value, name: &str| {
        diff["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["field"] == name)
            .unwrap()
            .clone()
    };
    assert_eq!(
        field(&diff, "artist_type")["musicbrainz"]["comparison"],
        "differs"
    );
    assert_eq!(
        field(&diff, "end_date")["musicbrainz"]["comparison"],
        "missing"
    );

    let picks = json!({"picks": {
        "artist_type": "musicbrainz",
        "area": "musicbrainz",
        "country": "musicbrainz",
        "begin_date": "musicbrainz",
        "sort_name": "musicbrainz",
    }});
    let pulled = browser.post(&pull, Some(picks)).await;
    assert_ok(&pulled);
    assert_eq!(
        field(&pulled.body, "area")["musicbrainz"]["comparison"],
        "same"
    );
    assert_eq!(
        field(&pulled.body, "area")["pulled"]["source"],
        "musicbrainz"
    );
    let after = browser.get(&url).await.body;
    assert_eq!(after["artist_type"], "person");
    assert_eq!(after["begin_date"], "1983-01-19");
    assert_eq!(after["sort_name"], "Utada, Hikaru");
    assert_eq!(after["disambiguation"], Value::Null, "not picked");

    // MusicBrainz corrects the area: changed upstream.
    let mut changed = fixture(&format!("artist-{UTADA}.json"));
    changed["area"]["name"] = json!("Tokyo");
    fake.serve(&format!("/ws/2/artist/{UTADA}"), changed);
    let refreshed = browser
        .post(
            &format!("/api/artists/{id}/snapshots"),
            Some(json!({"source": "musicbrainz"})),
        )
        .await;
    assert_ok(&refreshed);
    let diff = browser.get(&pull).await.body;
    assert_eq!(
        field(&diff, "area")["musicbrainz"]["changed_upstream"],
        true
    );
    assert_eq!(
        field(&diff, "country")["musicbrainz"]["changed_upstream"],
        false
    );
    // The Snapshot pulled from stays while fields were.
    let first = field(&diff, "area")["pulled"]["snapshot_id"].clone();
    let refused = browser
        .delete(&format!("/api/artists/{id}/snapshots/{first}"))
        .await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{:?}", refused.body);

    // Undone as one.
    let history = browser.get(&format!("/api/history/artist/{id}")).await;
    let set = history.body["change_sets"][0]["id"].as_i64().unwrap();
    assert_ok(
        &browser
            .post(&format!("/api/change-sets/{set}/undo"), None)
            .await,
    );
    let undone = browser.get(&url).await.body;
    assert_eq!(undone["artist_type"], Value::Null);
    assert_eq!(undone["sort_name"], "宇多田ヒカル");
}

/// An Artist linked to Discogs too, with no Discogs account to ask it with:
/// its Pull goes on with MusicBrainz and says Discogs didn't answer, since
/// Discogs has none of these fields anyway (#991).
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_artist_pulls_from_musicbrainz_when_discogs_cant_be_asked(pool: PgPool) {
    let (_fake, mut browser) = setup(&pool).await;
    let made = browser
        .post(
            "/api/artists",
            Some(json!({
                "name": {"original": "宇多田ヒカル"},
                "musicbrainz_id": UTADA,
                "discogs_id": 23755,
            })),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    let id = made.body["id"].as_i64().unwrap();
    let pull = format!("/api/artists/{id}/pull");

    let diff = browser.get(&pull).await;
    assert_ok(&diff);
    let diff = diff.body;
    assert_eq!(diff["musicbrainz"]["upstream"]["area"], "Japan", "{diff}");
    assert_eq!(diff["discogs"], Value::Null, "{diff}");
    let failed = diff["failed"].as_array().unwrap();
    assert_eq!(failed.len(), 1, "{diff}");
    assert_eq!(failed[0]["source"], "discogs");
    assert!(
        failed[0]["reason"].as_str().unwrap().contains("Discogs"),
        "{diff}"
    );

    let pulled = browser
        .post(&pull, Some(json!({"picks": {"area": "musicbrainz"}})))
        .await;
    assert_ok(&pulled);
    assert_eq!(
        browser.get(&format!("/api/artists/{id}")).await.body["area"],
        "Japan"
    );

    // Picking Discogs, which can't be asked, still says why.
    let refused = browser
        .post(&pull, Some(json!({"picks": {"area": "discogs"}})))
        .await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{:?}", refused.body);

    // With no source answering at all, the diff is that source's error.
    let only = browser
        .post(
            "/api/artists",
            Some(json!({"name": {"original": "Only Discogs"}, "discogs_id": 23756})),
        )
        .await;
    let only = only.body["id"].as_i64().unwrap();
    let refused = browser.get(&format!("/api/artists/{only}/pull")).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{:?}", refused.body);
}
