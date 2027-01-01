//! Scan matching by catalogue number (#863): a Found album's files'
//! catalogue numbers against every one of a Release's Labels and its
//! linked Snapshots', and Discogs asked by each of them.

use crate::support;

use axum::http::StatusCode;
use discurator_server::{
    auth::{self, Identity, session},
    musicbrainz::client::SearchQuery,
    router,
    scans::matching,
    secret_key::SecretKey,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{
    Browser,
    fake_discogs::{FakeDiscogs, TOKEN},
    fake_musicbrainz::FakeMusicBrainz,
};

#[track_caller]
fn ok(response: support::Response) -> Value {
    assert!(
        response.status.is_success(),
        "{} {:?}",
        response.status,
        response.body
    );
    response.body
}

/// A Found album of two tracks, tagged with these catalogue numbers,
/// in a library of its own.
async fn found_album(pool: &PgPool, numbers: &[&str]) -> i64 {
    let agent: i64 = sqlx::query_scalar(
        "INSERT INTO agents (name, can_rip, can_host_media_libraries, token_hash) \
         VALUES ('nas', false, true, '\\x00') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    let library: i64 = sqlx::query_scalar(
        "INSERT INTO media_libraries (name, agent_id, root_path, folder_pattern, medium_pattern, \
         track_pattern) VALUES ('Lossless', $1, '/music', '{album}', '', '{track}') RETURNING id",
    )
    .bind(agent)
    .fetch_one(pool)
    .await
    .unwrap();
    let album: i64 = sqlx::query_scalar(
        "INSERT INTO found_albums (media_library_id, folder, track_count) \
         VALUES ($1, 'Example/Two Labels', 2) RETURNING id",
    )
    .bind(library)
    .fetch_one(pool)
    .await
    .unwrap();
    for track in 1..=2 {
        let mut tags = vec![
            json!({"name": "ALBUM", "value": "Two Labels"}),
            json!({"name": "ALBUMARTIST", "value": "Example Artist"}),
            json!({"name": "TITLE", "value": format!("Track {track}")}),
        ];
        for number in numbers {
            tags.push(json!({"name": "CATALOGNUMBER", "value": number}));
        }
        sqlx::query(
            "INSERT INTO found_album_files (found_album_id, path, kind, size, sha256, tags, track) \
             VALUES ($1, $2, 'track', 1, $3, $4, $5)",
        )
        .bind(album)
        .bind(format!("Example/Two Labels/{track}.flac"))
        .bind(format!("{track:064}"))
        .bind(Value::Array(tags))
        .bind(track)
        .execute(pool)
        .await
        .unwrap();
    }
    album
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_found_album_matches_any_catalogue_number_and_discogs_is_asked_for_each(pool: PgPool) {
    let musicbrainz = FakeMusicBrainz::start().await;
    let discogs = FakeDiscogs::start().await;
    let mut state =
        support::state_with_discogs(pool.clone(), discogs.client(), Some(SecretKey::generate()));
    state.musicbrainz = musicbrainz.client();
    let user = auth::sign_in(
        &pool,
        &Identity {
            issuer: "https://idp.example.test".to_owned(),
            subject: "kim".to_owned(),
            name: "Kim".to_owned(),
            email: None,
        },
    )
    .await
    .unwrap();
    let token = session::create(&pool, user.id, support::SESSION_LIFETIME)
        .await
        .unwrap();
    let mut browser = Browser::new(router(state.clone()));
    browser.cookies.insert(session::COOKIE.to_owned(), token);
    let collection = ok(browser
        .post("/api/collections", Some(json!({"name": "CDs"})))
        .await);
    let collection = collection["id"].as_i64().unwrap();
    ok(browser
        .put(
            &format!("/api/collections/{collection}/discogs"),
            json!({"token": TOKEN}),
        )
        .await);
    let artist = ok(browser
        .post(
            "/api/artists",
            Some(json!({"name": {"original": "Example Artist"}})),
        )
        .await);
    // Here, with the files' second number as its second Label, and a
    // Track more than the files: a Weak match, so the sources are asked.
    let made = browser
        .post(
            "/api/releases",
            Some(json!({
                "title": {"original": "Two Labels"},
                "artist_credit": {"entries": [{"artist_id": artist["id"]}]},
                "labels": [
                    {"label": "Other", "catalogue_number": "OTH-1"},
                    {"label": "Example", "catalogue_number": "EXR-3002"},
                ],
                "media": [{"position": 1, "tracks": (1..=3).map(|n| json!({
                    "position": n, "title": {"original": format!("Track {n}")},
                })).collect::<Vec<_>>()}],
            })),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    let release = made.body["id"].as_i64().unwrap();

    let album = found_album(&pool, &["EXR-3001", "EXR-3002"]).await;
    // MusicBrainz is asked by the most common number, and has nothing.
    let lucene = SearchQuery {
        catalogue_number: Some("EXR-3001".to_owned()),
        ..SearchQuery::default()
    }
    .lucene()
    .unwrap();
    musicbrainz.serve_search(&lucene, json!({"count": 0, "offset": 0, "releases": []}));
    // Discogs has the first.
    discogs.serve_search(
        "catno",
        "EXR-3001",
        json!({
            "pagination": {"page": 1, "pages": 1, "per_page": 5, "items": 1, "urls": {}},
            "results": [{"id": 9201, "title": "Example Artist - Two Labels", "country": "Japan",
                         "year": "2001", "format": ["CD"], "label": ["Example"],
                         "catno": "EXR-3001", "barcode": []}],
        }),
    );
    discogs.clear_requests();

    let matched = matching::suggest(&state, album, true, Some(collection))
        .await
        .unwrap();
    assert_eq!(matched.lookup_failed, None);
    let ours = matched
        .suggestions
        .iter()
        .find(|suggestion| suggestion.release_id == Some(release))
        .expect("the Release here, by its second catalogue number");
    assert_eq!(
        serde_json::to_value(ours.matched_by).unwrap(),
        "catalogue_number"
    );
    let theirs = matched
        .suggestions
        .iter()
        .find(|suggestion| suggestion.discogs_id == Some(9201))
        .expect("Discogs' release with the first");
    assert_eq!(
        serde_json::to_value(theirs.matched_by).unwrap(),
        "catalogue_number"
    );
    // Discogs was asked for each of the files' numbers.
    let asked: Vec<String> = discogs
        .requests()
        .iter()
        .filter_map(|request| request.query.get("catno").cloned())
        .collect();
    assert_eq!(asked, ["EXR-3001", "EXR-3002"]);
}

// --- Strong matches (#1092) ---

use discurator_server::{
    AppState,
    scans::albums::{MatchedBy, Strength, Suggestion},
};

/// Every case's tracks: two, of these lengths.
const LENGTHS: [Option<u64>; 2] = [Some(180_000), Some(200_000)];

/// A library, a Collection linked to Discogs, an Artist, and the fake
/// sources, for matching Found albums one at a time.
struct Strong {
    pool: PgPool,
    state: AppState,
    browser: Browser,
    musicbrainz: FakeMusicBrainz,
    discogs: FakeDiscogs,
    library: i64,
    collection: i64,
    artist: Value,
}

impl Strong {
    async fn start(pool: PgPool) -> Self {
        let musicbrainz = FakeMusicBrainz::start().await;
        let discogs = FakeDiscogs::start().await;
        let mut state = support::state_with_discogs(
            pool.clone(),
            discogs.client(),
            Some(SecretKey::generate()),
        );
        state.musicbrainz = musicbrainz.client();
        let user = auth::sign_in(
            &pool,
            &Identity {
                issuer: "https://idp.example.test".to_owned(),
                subject: "kim".to_owned(),
                name: "Kim".to_owned(),
                email: None,
            },
        )
        .await
        .unwrap();
        let token = session::create(&pool, user.id, support::SESSION_LIFETIME)
            .await
            .unwrap();
        let mut browser = Browser::new(router(state.clone()));
        browser.cookies.insert(session::COOKIE.to_owned(), token);
        let collection = ok(browser
            .post("/api/collections", Some(json!({"name": "CDs"})))
            .await)["id"]
            .as_i64()
            .unwrap();
        ok(browser
            .put(
                &format!("/api/collections/{collection}/discogs"),
                json!({"token": TOKEN}),
            )
            .await);
        let artist = ok(browser
            .post(
                "/api/artists",
                Some(json!({"name": {"original": "Example Artist"}})),
            )
            .await);
        let agent: i64 = sqlx::query_scalar(
            "INSERT INTO agents (name, can_rip, can_host_media_libraries, token_hash) \
             VALUES ('nas', false, true, '\\x00') RETURNING id",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        let library: i64 = sqlx::query_scalar(
            "INSERT INTO media_libraries (name, agent_id, root_path, folder_pattern, \
             medium_pattern, track_pattern) \
             VALUES ('Lossless', $1, '/music', '{album}', 'CD{disc}', '{track:02} - {title}') \
             RETURNING id",
        )
        .bind(agent)
        .fetch_one(&pool)
        .await
        .unwrap();
        Self {
            pool,
            state,
            browser,
            musicbrainz,
            discogs,
            library,
            collection,
            artist,
        }
    }

    /// A Found album `title` by Example Artist, with these more tags and
    /// its tracks of these lengths.
    async fn album(&self, title: &str, more: &[(&str, &str)], lengths: &[Option<u64>]) -> i64 {
        let album: i64 = sqlx::query_scalar(
            "INSERT INTO found_albums (media_library_id, folder, track_count) \
             VALUES ($1, $2 || ' ' || (SELECT count(*) FROM found_albums), $3) RETURNING id",
        )
        .bind(self.library)
        .bind(format!("Example Artist/{title}"))
        .bind(lengths.len() as i32)
        .fetch_one(&self.pool)
        .await
        .unwrap();
        for (index, length) in lengths.iter().enumerate() {
            let track = index + 1;
            let mut tags = vec![
                json!({"name": "ALBUM", "value": title}),
                json!({"name": "ALBUMARTIST", "value": "Example Artist"}),
                json!({"name": "TITLE", "value": format!("Track {track}")}),
            ];
            for (name, value) in more {
                tags.push(json!({"name": name, "value": value}));
            }
            sqlx::query(
                "INSERT INTO found_album_files (found_album_id, path, kind, size, sha256, tags, \
                 audio, track) VALUES ($1, $2, 'track', 1, $3, $4, $5, $6)",
            )
            .bind(album)
            .bind(format!("Example Artist/{title}/{track}.flac"))
            .bind(format!("{album:032}{track:032}"))
            .bind(Value::Array(tags))
            .bind(length.map(|ms| json!({"duration_ms": ms})))
            .bind(track as i32)
            .execute(&self.pool)
            .await
            .unwrap();
        }
        album
    }

    /// A Release here by Example Artist: `fields` (its title, codes, …) and
    /// tracks of these lengths.
    async fn release(&mut self, fields: Value, lengths: &[Option<i64>]) -> i64 {
        let mut release = json!({
            "artist_credit": {"entries": [{"artist_id": self.artist["id"]}]},
            "media": [{"position": 1, "tracks": lengths.iter().enumerate().map(|(i, length)| json!({
                "position": i + 1, "title": {"original": format!("Track {}", i + 1)},
                "length_ms": length,
            })).collect::<Vec<_>>()}],
        });
        for (key, value) in fields.as_object().unwrap() {
            release[key] = value.clone();
        }
        let made = self.browser.post("/api/releases", Some(release)).await;
        assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
        made.body["id"].as_i64().unwrap()
    }

    async fn suggest(&self, album: i64) -> Vec<Suggestion> {
        let matched = matching::suggest(&self.state, album, true, Some(self.collection))
            .await
            .unwrap();
        assert_eq!(matched.lookup_failed, None);
        matched.suggestions
    }
}

/// A MusicBrainz release `title` by Example Artist, of tracks of these
/// lengths.
fn musicbrainz_release(id: &str, title: &str, lengths: &[Option<i64>]) -> Value {
    json!({
        "id": id, "title": title, "status": "Official",
        "artist-credit": [{"name": "Example Artist", "joinphrase": "",
                           "artist": {"id": "0e5ca1b4-0000-4000-8000-0000000000a1",
                                      "name": "Example Artist", "sort-name": "Artist, Example"}}],
        "media": [{"position": 1, "format": "CD", "track-count": lengths.len(),
                   "tracks": lengths.iter().enumerate().map(|(i, length)| json!({
                       "position": i + 1, "number": (i + 1).to_string(),
                       "title": format!("Track {}", i + 1), "length": length,
                   })).collect::<Vec<_>>()}],
    })
}

/// MusicBrainz's search finding these releases, each with as many tracks
/// as `track_count`, `count` in all.
fn musicbrainz_found(releases: &[(&str, &str)], track_count: usize, count: usize) -> Value {
    json!({
        "count": count, "offset": 0,
        "releases": releases.iter().map(|(id, title)| json!({
            "id": id, "title": title, "score": 100,
            "artist-credit": [{"name": "Example Artist", "joinphrase": ""}],
            "media": [{"position": 1, "format": "CD", "track-count": track_count}],
        })).collect::<Vec<_>>(),
    })
}

/// A Discogs release `title` by Example Artist, of tracks of these lengths
/// (`m:ss`, or `""` for unknown).
fn discogs_release(id: i64, title: &str, durations: &[&str]) -> Value {
    json!({
        "id": id, "title": title, "status": "Accepted",
        "artists": [{"id": 77, "name": "Example Artist", "anv": "", "join": ""}],
        "formats": [{"name": "CD", "qty": "1", "descriptions": ["Album"]}],
        "tracklist": durations.iter().enumerate().map(|(i, duration)| json!({
            "position": (i + 1).to_string(), "type_": "track",
            "title": format!("Track {}", i + 1), "duration": duration,
        })).collect::<Vec<_>>(),
    })
}

/// A valid EAN-13 ending its twelve digits `n`.
fn ean(n: u64) -> String {
    let digits = format!("{:012}", 400_000_000_000 + n);
    let sum: u32 = digits
        .bytes()
        .enumerate()
        .map(|(i, b)| u32::from(b - b'0') * if i % 2 == 0 { 1 } else { 3 })
        .sum();
    format!("{digits}{}", (10 - sum % 10) % 10)
}

fn lucene(barcode: Option<&str>, catalogue_number: Option<&str>) -> String {
    SearchQuery {
        barcode: barcode.map(str::to_owned),
        catalogue_number: catalogue_number.map(str::to_owned),
        ..SearchQuery::default()
    }
    .lucene()
    .unwrap()
}

/// The suggestion of the Release `id` here, or of the source's release.
#[track_caller]
fn of(suggestions: &[Suggestion], which: impl Fn(&Suggestion) -> bool) -> &Suggestion {
    suggestions
        .iter()
        .find(|s| which(s))
        .unwrap_or_else(|| panic!("not suggested: {suggestions:#?}"))
}

const FULL: [Option<i64>; 2] = [Some(181_000), Some(198_000)];

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_id_or_code_with_the_title_and_every_length_agreeing_is_strong(pool: PgPool) {
    let mut s = Strong::start(pool).await;

    // Releases here, by a Discogs ID, a barcode, a catalogue number, and a
    // barcode with the files' title only as a Variant.
    let by_discogs = s
        .release(
            json!({"title": {"original": "Case A"}, "discogs_id": 5101}),
            &FULL,
        )
        .await;
    let album = s
        .album("Case A", &[("DISCOGS_RELEASE_ID", "5101")], &LENGTHS)
        .await;
    let found = s.suggest(album).await;
    let ours = of(&found, |x| x.release_id == Some(by_discogs));
    assert_eq!(ours.strength, Strength::Strong, "{found:#?}");
    assert_eq!(
        ours.why,
        "the files' Discogs release ID is this Release's, and its title and every track's \
         length agree"
    );
    let barcode = ean(1);
    let by_barcode = s
        .release(
            json!({"title": {"original": "Case B"}, "barcode": barcode}),
            &FULL,
        )
        .await;
    let album = s.album("Case B", &[("BARCODE", &barcode)], &LENGTHS).await;
    let found = s.suggest(album).await;
    assert_eq!(found[0].release_id, Some(by_barcode), "{found:#?}");
    assert_eq!(found[0].strength, Strength::Strong, "{found:#?}");
    let by_number = s
        .release(
            json!({"title": {"original": "Case C"},
                   "labels": [{"label": "Example", "catalogue_number": "CASE-C1"}]}),
            &FULL,
        )
        .await;
    let album = s
        .album("Case C", &[("CATALOGNUMBER", "CASE-C1")], &LENGTHS)
        .await;
    let found = s.suggest(album).await;
    assert_eq!(found[0].release_id, Some(by_number), "{found:#?}");
    assert_eq!(found[0].strength, Strength::Strong, "{found:#?}");
    let barcode = ean(2);
    let by_variant = s
        .release(
            json!({"title": {"original": "ケース", "variants": [{"tag": "ja-Latn", "value": "Case H"}]},
                   "barcode": barcode}),
            &FULL,
        )
        .await;
    let album = s.album("Case H", &[("BARCODE", &barcode)], &LENGTHS).await;
    let found = s.suggest(album).await;
    assert_eq!(found[0].release_id, Some(by_variant), "{found:#?}");
    assert_eq!(found[0].strength, Strength::Strong, "{found:#?}");

    // On MusicBrainz, by the files' MusicBrainz album ID, fetched.
    let mbid = "5d000000-0000-4000-8000-00000000000d";
    s.musicbrainz.serve(
        &format!("/ws/2/release/{mbid}"),
        musicbrainz_release(mbid, "Case D", &FULL),
    );
    let album = s
        .album("Case D", &[("MUSICBRAINZ_ALBUMID", mbid)], &LENGTHS)
        .await;
    let found = s.suggest(album).await;
    assert_eq!(found[0].musicbrainz_id.unwrap().to_string(), mbid);
    assert_eq!(found[0].strength, Strength::Strong, "{found:#?}");
    assert_eq!(
        found[0].why,
        "the files' MusicBrainz album ID, and its title and every track's length agree"
    );
    // On Discogs, by the files' Discogs release ID, fetched with the
    // Collection's token.
    s.discogs.serve(
        "/releases/9601",
        discogs_release(9601, "Case E", &["3:01", "3:18"]),
    );
    let album = s
        .album("Case E", &[("DISCOGS_RELEASE_ID", "9601")], &LENGTHS)
        .await;
    let found = s.suggest(album).await;
    assert_eq!(found[0].discogs_id, Some(9601), "{found:#?}");
    assert_eq!(found[0].strength, Strength::Strong, "{found:#?}");
    // MusicBrainz's search by barcode, its one result fetched.
    let barcode = ean(3);
    let mbid = "5f000000-0000-4000-8000-00000000000f";
    s.musicbrainz.serve_search(
        &lucene(Some(&barcode), None),
        musicbrainz_found(&[(mbid, "Case F")], 2, 1),
    );
    s.musicbrainz.serve(
        &format!("/ws/2/release/{mbid}"),
        musicbrainz_release(mbid, "Case F", &FULL),
    );
    let album = s.album("Case F", &[("BARCODE", &barcode)], &LENGTHS).await;
    let found = s.suggest(album).await;
    assert_eq!(found[0].musicbrainz_id.unwrap().to_string(), mbid);
    assert_eq!(found[0].strength, Strength::Strong, "{found:#?}");
    // Discogs' search by catalogue number, MusicBrainz having nothing.
    s.discogs.serve_search(
        "catno",
        "CASE-G1",
        json!({"pagination": {"page": 1, "pages": 1, "per_page": 5, "items": 1, "urls": {}},
               "results": [{"id": 9701, "title": "Example Artist - Case G"}]}),
    );
    s.discogs.serve(
        "/releases/9701",
        discogs_release(9701, "Case G", &["3:01", "3:18"]),
    );
    let album = s
        .album("Case G", &[("CATALOGNUMBER", "CASE-G1")], &LENGTHS)
        .await;
    let found = s.suggest(album).await;
    assert_eq!(found[0].discogs_id, Some(9701), "{found:#?}");
    assert_eq!(found[0].strength, Strength::Strong, "{found:#?}");
    // A release MusicBrainz's search finds that a Release here is linked
    // to is that Release.
    let barcode = ean(4);
    let mbid = "51000000-0000-4000-8000-000000000011";
    let linked = s
        .release(
            json!({"title": {"original": "Case L"}, "musicbrainz_id": mbid}),
            &FULL,
        )
        .await;
    s.musicbrainz.serve_search(
        &lucene(Some(&barcode), None),
        musicbrainz_found(&[(mbid, "Case L")], 2, 1),
    );
    let album = s
        .album("Case L, Again", &[("BARCODE", &barcode)], &LENGTHS)
        .await;
    let found = s.suggest(album).await;
    assert_eq!(found[0].release_id, Some(linked), "{found:#?}");
    assert_eq!(
        found[0].strength,
        Strength::Good,
        "another title: {found:#?}"
    );
    assert!(found.iter().all(|x| x.release_id.is_some()), "{found:#?}");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn each_condition_failing_alone_keeps_it_from_being_strong(pool: PgPool) {
    let mut s = Strong::start(pool).await;
    let mut case = 10;
    let mut barcoded = async |s: &mut Strong,
                              title: &str,
                              ours: &[Option<i64>],
                              files: &[Option<u64>],
                              title_here: &str| {
        case += 1;
        let barcode = ean(case);
        let release = s
            .release(
                json!({"title": {"original": title_here}, "barcode": barcode}),
                ours,
            )
            .await;
        let album = s.album(title, &[("BARCODE", &barcode)], files).await;
        let found = s.suggest(album).await;
        of(&found, |x| x.release_id == Some(release)).clone()
    };
    // The files' title, the Release's lengths, the files', the Release's
    // title, and what that makes of it.
    type Case<'a> = (
        &'a str,
        &'a [Option<i64>],
        &'a [Option<u64>],
        &'a str,
        Strength,
        &'a str,
    );
    let cases: [Case; 6] = [
        (
            "Case T",
            &FULL,
            &LENGTHS,
            "Other Title",
            Strength::Good,
            "with as many tracks, but another title",
        ),
        (
            "Case K",
            &[Some(181_000), Some(198_000), Some(60_000)],
            &LENGTHS,
            "Case K",
            Strength::Weak,
            "but it has 3 tracks",
        ),
        (
            "Case M",
            &[Some(181_000), Some(206_000)],
            &LENGTHS,
            "Case M",
            Strength::Good,
            "but track 2 of another length",
        ),
        (
            "Case U",
            &[Some(181_000), None],
            &LENGTHS,
            "Case U",
            Strength::Good,
            "but not every track's length is known",
        ),
        (
            "Case V",
            &FULL,
            &[Some(180_000), None],
            "Case V",
            Strength::Good,
            "but not every track's length is known",
        ),
        (
            "★",
            &FULL,
            &LENGTHS,
            "☆",
            Strength::Good,
            "but another title",
        ),
    ];
    for (title, ours, files, title_here, wanted, why) in cases {
        let suggestion = barcoded(&mut s, title, ours, files, title_here).await;
        assert_eq!(suggestion.strength, wanted, "{title}: {suggestion:#?}");
        assert!(suggestion.why.ends_with(why), "{title}: {suggestion:#?}");
    }
    // A title of symbols alone agrees with itself.
    let suggestion = barcoded(&mut s, "★", &FULL, &LENGTHS, "★").await;
    assert_eq!(suggestion.strength, Strength::Strong, "{suggestion:#?}");

    // No ID or code: the artist and title, however well the rest agrees.
    let named = s
        .release(json!({"title": {"original": "Case N"}}), &FULL)
        .await;
    let album = s.album("Case N", &[], &LENGTHS).await;
    let found = s.suggest(album).await;
    let ours = of(&found, |x| x.release_id == Some(named));
    assert_eq!(ours.strength, Strength::Good, "{found:#?}");
    assert!(
        ours.why.ends_with("but no ID or code says it is this one"),
        "{found:#?}"
    );

    // A Release here by the Discogs ID, a length unknown: good, and the
    // Discogs release isn't suggested beside it.
    let by_discogs = s
        .release(
            json!({"title": {"original": "Case Z"}, "discogs_id": 5301}),
            &[Some(181_000), None],
        )
        .await;
    let album = s
        .album("Case Z", &[("DISCOGS_RELEASE_ID", "5301")], &LENGTHS)
        .await;
    let found = s.suggest(album).await;
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].release_id, Some(by_discogs));
    assert_eq!(found[0].strength, Strength::Good);

    // On MusicBrainz, a length it doesn't know.
    let mbid = "5e000000-0000-4000-8000-00000000000e";
    s.musicbrainz.serve(
        &format!("/ws/2/release/{mbid}"),
        musicbrainz_release(mbid, "Case W", &[Some(181_000), None]),
    );
    let album = s
        .album("Case W", &[("MUSICBRAINZ_ALBUMID", mbid)], &LENGTHS)
        .await;
    let found = s.suggest(album).await;
    assert_eq!(found[0].strength, Strength::Good, "{found:#?}");
    assert!(
        found[0].why.ends_with("not every track's length is known"),
        "{found:#?}"
    );
    // One MusicBrainz no longer has isn't suggested.
    let album = s
        .album(
            "Case X",
            &[(
                "MUSICBRAINZ_ALBUMID",
                "5a000000-0000-4000-8000-0000000000aa",
            )],
            &LENGTHS,
        )
        .await;
    let found = s.suggest(album).await;
    assert!(found.is_empty(), "{found:#?}");
    // A barcode on more releases than were looked at.
    let barcode = ean(30);
    let mbid = "5b000000-0000-4000-8000-0000000000bb";
    s.musicbrainz.serve_search(
        &lucene(Some(&barcode), None),
        musicbrainz_found(&[(mbid, "Case Y")], 2, 7),
    );
    s.musicbrainz.serve(
        &format!("/ws/2/release/{mbid}"),
        musicbrainz_release(mbid, "Case Y", &FULL),
    );
    s.musicbrainz.clear_requests();
    let album = s.album("Case Y", &[("BARCODE", &barcode)], &LENGTHS).await;
    let found = s.suggest(album).await;
    assert_eq!(found[0].strength, Strength::Good, "{found:#?}");
    assert!(
        found[0].why.ends_with("but so it has on 6 others"),
        "{found:#?}"
    );
    assert!(
        !s.musicbrainz
            .paths()
            .contains(&format!("/ws/2/release/{mbid}"))
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn none_is_strong_beside_another_or_beside_a_release_here(pool: PgPool) {
    let mut s = Strong::start(pool).await;

    // Two Releases here with the files' barcode, both agreeing.
    let barcode = ean(40);
    let first = s
        .release(
            json!({"title": {"original": "Twice"}, "barcode": barcode}),
            &FULL,
        )
        .await;
    let second = s
        .release(
            json!({"title": {"original": "Twice"}, "barcode": barcode}),
            &FULL,
        )
        .await;
    let album = s.album("Twice", &[("BARCODE", &barcode)], &LENGTHS).await;
    let found = s.suggest(album).await;
    for release in [first, second] {
        let ours = of(&found, |x| x.release_id == Some(release));
        assert_eq!(ours.strength, Strength::Good, "{found:#?}");
        assert!(
            ours.why
                .ends_with("but 2 releases match as well as each other"),
            "{found:#?}"
        );
    }
    // Today's strong match, a Release here by the MusicBrainz album ID,
    // beside another here by the Discogs release ID that agrees.
    let mbid = "52000000-0000-4000-8000-000000000022";
    let by_mbid = s
        .release(
            json!({"title": {"original": "Both"}, "musicbrainz_id": mbid}),
            &[None, None],
        )
        .await;
    let by_discogs = s
        .release(
            json!({"title": {"original": "Both"}, "discogs_id": 5202}),
            &FULL,
        )
        .await;
    let album = s
        .album(
            "Both",
            &[
                ("MUSICBRAINZ_ALBUMID", mbid),
                ("DISCOGS_RELEASE_ID", "5202"),
            ],
            &LENGTHS,
        )
        .await;
    let found = s.suggest(album).await;
    assert_eq!(
        of(&found, |x| x.release_id == Some(by_mbid)).strength,
        Strength::Good
    );
    assert_eq!(
        of(&found, |x| x.release_id == Some(by_discogs)).strength,
        Strength::Good
    );
    // Without the second, it stays strong.
    let album = s
        .album("Both", &[("MUSICBRAINZ_ALBUMID", mbid)], &LENGTHS)
        .await;
    let found = s.suggest(album).await;
    assert_eq!(found[0].release_id, Some(by_mbid));
    assert_eq!(found[0].strength, Strength::Strong, "{found:#?}");
    // The tags' MusicBrainz and Discogs releases, both agreeing, which
    // MusicBrainz doesn't link to each other.
    let mbid = "53000000-0000-4000-8000-000000000033";
    s.musicbrainz.serve(
        &format!("/ws/2/release/{mbid}"),
        musicbrainz_release(mbid, "Pair", &FULL),
    );
    s.discogs.serve(
        "/releases/9801",
        discogs_release(9801, "Pair", &["3:01", "3:18"]),
    );
    let album = s
        .album(
            "Pair",
            &[
                ("MUSICBRAINZ_ALBUMID", mbid),
                ("DISCOGS_RELEASE_ID", "9801"),
            ],
            &LENGTHS,
        )
        .await;
    let found = s.suggest(album).await;
    assert_eq!(found.len(), 2, "{found:#?}");
    assert!(
        found.iter().all(|x| x.strength == Strength::Good),
        "{found:#?}"
    );

    // A Release here suggested, however weakly: the MusicBrainz release
    // isn't strong, and isn't even asked for.
    let mbid = "54000000-0000-4000-8000-000000000044";
    s.musicbrainz.serve(
        &format!("/ws/2/release/{mbid}"),
        musicbrainz_release(mbid, "Here Too", &FULL),
    );
    let here = s
        .release(json!({"title": {"original": "Here Too"}}), &[None, None])
        .await;
    s.musicbrainz.clear_requests();
    let album = s
        .album("Here Too", &[("MUSICBRAINZ_ALBUMID", mbid)], &LENGTHS)
        .await;
    let found = s.suggest(album).await;
    assert_eq!(
        of(&found, |x| x.release_id == Some(here)).strength,
        Strength::Weak
    );
    let theirs = of(&found, |x| {
        x.musicbrainz_id.is_some_and(|id| id.to_string() == mbid)
    });
    assert_eq!(theirs.strength, Strength::Good, "{found:#?}");
    assert!(
        theirs
            .why
            .ends_with("but a Release here may be the same album"),
        "{found:#?}"
    );
    assert!(
        s.musicbrainz.paths().is_empty(),
        "{:?}",
        s.musicbrainz.paths()
    );
}

/// `release` (a MusicBrainz release document) linking to the Discogs
/// release `discogs`, as its `url-rels` say.
fn linking(mut release: Value, discogs: i64) -> Value {
    release["relations"] = json!([{
        "type": "discogs", "target-type": "url", "direction": "forward",
        "url": {"resource": format!("https://www.discogs.com/release/{discogs}-Example-Artist")},
    }]);
    release
}

/// A two-track Exact Audio Copy log of 30 sectors a track, and its disc ID.
fn eac_log() -> (String, String) {
    let toc = discurator_protocol::DiscToc {
        tracks: vec![
            discurator_protocol::TocEntry {
                number: 1,
                start: 0,
                data: false,
            },
            discurator_protocol::TocEntry {
                number: 2,
                start: 30,
                data: false,
            },
        ],
        lead_out: 60,
    };
    let (disc_id, _) = discurator_server::scans::logs::disc_id(&toc).unwrap();
    let text = "Exact Audio Copy V1.6 from 23. October 2020\n\nEAC extraction logfile from 1. \
        January 2021, 12:00\n\nExample Artist / Logged\n\nUsed drive  : EXAMPLE DVD-RW DV-1000   \
        Adapter: 1  ID: 0\n\nRead offset correction                      : 6\n\nTOC of the \
        extracted CD\n\n     Track |   Start  |  Length  | Start sector | End sector \n    \
        ---------------------------------------------------------\n        1  |  0:00.00 |  \
        0:00.30 |         0    |        29   \n        2  |  0:00.30 |  0:00.30 |        30    \
        |        59   \n\nTrack  1\n\n     Test CRC 0000000A\n     Copy CRC 0000000A\n     \
        Copy OK\n\nTrack  2\n\n     Test CRC 0000000B\n     Copy CRC 0000000B\n     Copy OK\n\n\
        No errors occurred\n\nEnd of status report\n";
    (text.to_owned(), disc_id)
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_musicbrainz_and_a_discogs_release_it_links_are_one_strong_match(pool: PgPool) {
    let s = Strong::start(pool).await;

    // Both IDs in the tags, both agreeing, and MusicBrainz linking them:
    // one Strong suggestion carrying both.
    let mbid = "61000000-0000-4000-8000-000000000061";
    s.musicbrainz.serve(
        &format!("/ws/2/release/{mbid}"),
        linking(musicbrainz_release(mbid, "Linked", &FULL), 9911),
    );
    s.discogs.serve(
        "/releases/9911",
        discogs_release(9911, "Linked", &["3:01", "3:18"]),
    );
    let album = s
        .album(
            "Linked",
            &[
                ("MUSICBRAINZ_ALBUMID", mbid),
                ("DISCOGS_RELEASE_ID", "9911"),
            ],
            &LENGTHS,
        )
        .await;
    s.musicbrainz.clear_requests();
    let found = s.suggest(album).await;
    assert_eq!(found.len(), 1, "{found:#?}");
    let one = &found[0];
    assert_eq!(one.strength, Strength::Strong, "{found:#?}");
    assert_eq!(one.musicbrainz_id.unwrap().to_string(), mbid);
    assert_eq!(one.discogs_id, Some(9911));
    assert_eq!(one.release_id, None);
    assert_eq!(
        one.why,
        "the files' MusicBrainz album ID, and its title and every track's length agree, and \
         MusicBrainz links it to Discogs release 9911: one edition"
    );
    // The release was asked for once, with its links in the same request.
    let asked: Vec<_> = s
        .musicbrainz
        .requests()
        .into_iter()
        .filter(|request| request.path == format!("/ws/2/release/{mbid}"))
        .collect();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(asked[0].query["inc"].contains("url-rels"), "{asked:?}");

    // Only the Discogs release agreeing in full: Strong all the same, as
    // the stronger of the two says.
    let mbid = "62000000-0000-4000-8000-000000000062";
    s.musicbrainz.serve(
        &format!("/ws/2/release/{mbid}"),
        linking(musicbrainz_release(mbid, "Half", &[None, None]), 9912),
    );
    s.discogs.serve(
        "/releases/9912",
        discogs_release(9912, "Half", &["3:01", "3:18"]),
    );
    let album = s
        .album(
            "Half",
            &[
                ("MUSICBRAINZ_ALBUMID", mbid),
                ("DISCOGS_RELEASE_ID", "9912"),
            ],
            &LENGTHS,
        )
        .await;
    let found = s.suggest(album).await;
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].strength, Strength::Strong, "{found:#?}");
    assert_eq!(found[0].musicbrainz_id.unwrap().to_string(), mbid);
    assert_eq!(found[0].discogs_id, Some(9912));
    assert_eq!(
        found[0].why,
        format!(
            "the files' Discogs release ID, and its title and every track's length agree, and \
             MusicBrainz links its release {mbid} to it: one edition"
        )
    );

    // A rip log's disc ID finding one MusicBrainz release, and the tags
    // naming the Discogs release it links to.
    let (log, disc_id) = eac_log();
    let mbid = "63000000-0000-4000-8000-000000000063";
    s.musicbrainz.serve(
        &format!("/ws/2/discid/{disc_id}"),
        json!({"id": disc_id, "releases": [
            linking(musicbrainz_release(mbid, "Logged", &FULL), 9913),
        ]}),
    );
    s.discogs.serve(
        "/releases/9913",
        discogs_release(9913, "Logged", &["3:01", "3:18"]),
    );
    let album = s
        .album("Logged", &[("DISCOGS_RELEASE_ID", "9913")], &LENGTHS)
        .await;
    sqlx::query(
        "INSERT INTO found_album_files (found_album_id, path, kind, size, sha256, text) \
         VALUES ($1, 'Example Artist/Logged/rip.log', 'extra', 1, $2, $3)",
    )
    .bind(album)
    .bind(format!("{album:032}{:032}", 99))
    .bind(log)
    .execute(&s.pool)
    .await
    .unwrap();
    s.musicbrainz.clear_requests();
    let found = s.suggest(album).await;
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].strength, Strength::Strong, "{found:#?}");
    assert_eq!(found[0].matched_by, MatchedBy::DiscId);
    assert_eq!(found[0].musicbrainz_id.unwrap().to_string(), mbid);
    assert_eq!(found[0].discogs_id, Some(9913));
    assert!(
        found[0]
            .why
            .ends_with("and MusicBrainz links it to Discogs release 9913: one edition"),
        "{found:#?}"
    );
    // Its links came with the disc ID's answer: nothing more was asked.
    let paths = s.musicbrainz.paths();
    assert_eq!(paths, [format!("/ws/2/discid/{disc_id}")], "{paths:?}");
    assert!(s.musicbrainz.requests()[0].query["inc"].contains("url-rels"));

    // Two releases MusicBrainz doesn't link to each other stay two: this
    // one links to another Discogs release.
    let mbid = "64000000-0000-4000-8000-000000000064";
    s.musicbrainz.serve(
        &format!("/ws/2/release/{mbid}"),
        linking(musicbrainz_release(mbid, "Apart", &FULL), 1),
    );
    s.discogs.serve(
        "/releases/9914",
        discogs_release(9914, "Apart", &["3:01", "3:18"]),
    );
    let album = s
        .album(
            "Apart",
            &[
                ("MUSICBRAINZ_ALBUMID", mbid),
                ("DISCOGS_RELEASE_ID", "9914"),
            ],
            &LENGTHS,
        )
        .await;
    let found = s.suggest(album).await;
    assert_eq!(found.len(), 2, "{found:#?}");
    for one in &found {
        assert_eq!(one.strength, Strength::Good, "{found:#?}");
        assert!(
            one.why
                .ends_with("but 2 releases match as well as each other"),
            "{found:#?}"
        );
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn confirming_one_edition_makes_a_release_linked_to_both(pool: PgPool) {
    let mut s = Strong::start(pool).await;
    let me = ok(s.browser.get("/api/me").await);
    discurator_server::users::set_admin(&s.pool, me["id"].as_i64().unwrap(), true)
        .await
        .unwrap();
    let mbid = "65000000-0000-4000-8000-000000000065";
    s.musicbrainz.serve(
        &format!("/ws/2/release/{mbid}"),
        linking(musicbrainz_release(mbid, "Edition", &FULL), 9915),
    );
    s.discogs.serve(
        "/releases/9915",
        discogs_release(9915, "Edition", &["3:01", "3:18"]),
    );
    let album = s
        .album(
            "Edition",
            &[
                ("MUSICBRAINZ_ALBUMID", mbid),
                ("DISCOGS_RELEASE_ID", "9915"),
            ],
            &LENGTHS,
        )
        .await;
    let found = s.suggest(album).await;
    assert_eq!(found.len(), 1, "{found:#?}");
    sqlx::query("UPDATE found_albums SET suggestions = $2, matched_at = now() WHERE id = $1")
        .bind(album)
        .bind(serde_json::to_value(&found).unwrap())
        .execute(&s.pool)
        .await
        .unwrap();

    // The Sheet's album: one suggestion, proposing the MusicBrainz release,
    // a Strong match.
    let read = ok(s.browser.get(&format!("/api/found-albums/{album}")).await);
    assert_eq!(read["suggestions"].as_array().unwrap().len(), 1, "{read}");
    assert_eq!(read["suggestions"][0]["discogs_id"], 9915);
    assert_eq!(read["proposal"]["release"]["from"], "musicbrainz");
    assert_eq!(read["proposal"]["strong"], true);

    let confirmed = s
        .browser
        .post(
            &format!("/api/found-albums/{album}/confirm"),
            Some(json!({"copy": {"kind": "new_digital_copy", "collection_id": s.collection}})),
        )
        .await;
    assert_eq!(
        confirmed.status,
        StatusCode::CREATED,
        "{:?}",
        confirmed.body
    );
    assert_eq!(confirmed.body["release_created"], true);
    let release = ok(s
        .browser
        .get(&format!("/api/releases/{}", confirmed.body["release_id"]))
        .await);
    assert_eq!(release["musicbrainz_id"], mbid, "{release}");
    assert_eq!(release["discogs_id"], 9915, "{release}");
    // With the Discogs release's Snapshot, as Add keeps it.
    let snapshots: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM source_snapshots WHERE release_id = $1 AND source = 'discogs'",
    )
    .bind(confirmed.body["release_id"].as_i64().unwrap())
    .fetch_one(&s.pool)
    .await
    .unwrap();
    assert_eq!(snapshots, 1);
}
