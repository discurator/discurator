//! A release's Discogs URL relations, both ways (#696): the MusicBrainz
//! client's `release_discogs_ids` and `discogs_release_musicbrainz_ids`,
//! against the fake MusicBrainz, with one recorded pair and hand-written
//! relations as `artist_matching.rs` has them.

use crate::support;

use serde_json::{Value, json};
use support::fake_musicbrainz::FakeMusicBrainz;
use uuid::Uuid;

/// Pink Floyd, The Wall (GB 2012 reissue), recorded: linked to its Discogs
/// release, which MusicBrainz's page for it links back.
const THE_WALL_2012: &str = "2f699239-bb45-48d3-b420-32c0fcd52972";
const THE_WALL_2012_DISCOGS: i64 = 3430390;

/// A made-up release, for hand-written relations.
const RELEASE: &str = "6a9a4f3e-0000-4000-8000-0000000000aa";
const OTHER_RELEASE: &str = "6a9a4f3e-0000-4000-8000-0000000000bb";

fn url_relation(kind: &str, resource: &str) -> Value {
    json!({
        "type": kind,
        "target-type": "url",
        "direction": "forward",
        "url": {"id": "6a9a4f3e-0000-4000-8000-000000000002", "resource": resource},
    })
}

#[tokio::test]
async fn a_recorded_release_and_its_discogs_page_link_each_other() {
    let fake = FakeMusicBrainz::start().await;
    let client = fake.client();
    let ids = client
        .release_discogs_ids(THE_WALL_2012.parse().unwrap())
        .await
        .unwrap();
    assert_eq!(ids, [THE_WALL_2012_DISCOGS]);
    let back = client
        .discogs_release_musicbrainz_ids(THE_WALL_2012_DISCOGS)
        .await
        .unwrap();
    assert_eq!(back, [THE_WALL_2012.parse::<Uuid>().unwrap()]);

    let requests = fake.requests();
    assert_eq!(requests.len(), 2, "{requests:?}");
    assert_eq!(requests[0].path, format!("/ws/2/release/{THE_WALL_2012}"));
    assert_eq!(requests[0].query["inc"], "url-rels");
    assert_eq!(requests[1].path, "/ws/2/url");
    assert_eq!(
        requests[1].query["resource"],
        format!("https://www.discogs.com/release/{THE_WALL_2012_DISCOGS}")
    );
    assert_eq!(requests[1].query["inc"], "release-rels");
}

/// Every form of a release URL counts, each release once; masters, other
/// relation types and other pages don't.
#[tokio::test]
async fn only_discogs_release_relations_count() {
    let fake = FakeMusicBrainz::start().await;
    fake.serve_release_urls(
        RELEASE,
        json!({"id": RELEASE, "relations": [
            url_relation("discogs", "https://www.discogs.com/master/2295"),
            url_relation("discogs", "http://discogs.com/release/111-Some-Title"),
            url_relation("discogs", "https://www.discogs.com/release/222"),
            url_relation("discogs", "https://www.discogs.com/release/111"),
            url_relation("amazon asin", "https://www.discogs.com/release/333"),
            url_relation("discogs", "https://www.discogs.com/artist/45467"),
        ]}),
    );
    let ids = fake
        .client()
        .release_discogs_ids(RELEASE.parse().unwrap())
        .await
        .unwrap();
    assert_eq!(ids, [111, 222]);
}

#[tokio::test]
async fn a_release_without_relations_has_none() {
    let fake = FakeMusicBrainz::start().await;
    fake.serve_release_urls(RELEASE, json!({"id": RELEASE}));
    let ids = fake
        .client()
        .release_discogs_ids(RELEASE.parse().unwrap())
        .await
        .unwrap();
    assert!(ids.is_empty());
}

/// A Discogs page MusicBrainz doesn't know is a 404, which is none; one it
/// knows answers each release once, and nothing that isn't a release.
#[tokio::test]
async fn a_discogs_page_answers_its_releases() {
    let fake = FakeMusicBrainz::start().await;
    let client = fake.client();
    assert!(
        client
            .discogs_release_musicbrainz_ids(999)
            .await
            .unwrap()
            .is_empty()
    );
    let release = |id: &str| {
        json!({"type": "discogs", "target-type": "release", "direction": "backward",
               "release": {"id": id, "title": "A Title"}})
    };
    fake.serve_url(
        "https://www.discogs.com/release/444",
        json!({"id": "6a9a4f3e-0000-4000-8000-000000000003",
        "resource": "https://www.discogs.com/release/444",
        "relations": [
            release(RELEASE),
            release(OTHER_RELEASE),
            release(RELEASE),
            {"type": "discogs", "target-type": "artist", "direction": "backward",
             "artist": {"id": OTHER_RELEASE, "name": "An Artist"}},
        ]}),
    );
    let ids = client.discogs_release_musicbrainz_ids(444).await.unwrap();
    assert_eq!(
        ids,
        [
            RELEASE.parse::<Uuid>().unwrap(),
            OTHER_RELEASE.parse().unwrap()
        ]
    );
}
