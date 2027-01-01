//! Listing, filtering, sorting and searching Releases (`GET /api/releases`)
//! and Copies (`GET /api/copies`): by hand on a few rows where the order
//! matters, and on the seeded household (`fixtures/seed.sql`) against
//! counts and orders worked out independently in SQL.

use crate::support;

use std::collections::HashSet;

use axum::http::StatusCode;
use discurator_server::auth::{self, Auth, Identity, session};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{Browser, Response};

async fn signed_in(pool: &PgPool, subject: &str) -> (i64, Browser) {
    let user = auth::sign_in(
        pool,
        &Identity {
            issuer: "https://idp.example.test".to_owned(),
            subject: subject.to_owned(),
            name: subject.to_owned(),
            email: None,
        },
    )
    .await
    .unwrap();
    let token = session::create(pool, user.id, support::SESSION_LIFETIME)
        .await
        .unwrap();
    let mut browser = Browser::new(support::app(pool.clone(), Auth::default()));
    browser.cookies.insert(session::COOKIE.to_owned(), token);
    (user.id, browser)
}

async fn seed(pool: &PgPool) {
    sqlx::raw_sql(include_str!("fixtures/seed.sql"))
        .execute(pool)
        .await
        .unwrap();
}

fn ok(response: Response) -> Value {
    assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
    response.body
}

async fn created(response: Response) -> Value {
    assert_eq!(response.status, StatusCode::CREATED, "{:?}", response.body);
    response.body
}

fn id(value: &Value) -> i64 {
    value["id"].as_i64().unwrap()
}

fn items<'a>(page: &'a Value, list: &str) -> &'a Vec<Value> {
    page[list].as_array().unwrap()
}

/// The Release of an item of either list.
fn release_of(item: &Value) -> &Value {
    if item.get("release").is_some() {
        &item["release"]
    } else {
        item
    }
}

fn titles(page: &Value, list: &str) -> Vec<String> {
    items(page, list)
        .iter()
        .map(|item| {
            release_of(item)["title"]["original"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect()
}

async fn count(pool: &PgPool, sql: &str) -> i64 {
    sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql.to_owned()))
        .fetch_one(pool)
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error}"))
}

fn assert_bad_request(response: &Response, needle: &str) {
    assert_eq!(
        response.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        response.body
    );
    assert_eq!(response.body["code"], "bad_request");
    let message = response.body["message"].as_str().unwrap();
    assert!(message.contains(needle), "{message:?} lacks {needle:?}");
}

// --- On a few rows ---

async fn artist(browser: &mut Browser, name: Value, sort_name: &str) -> i64 {
    id(&created(
        browser
            .post(
                "/api/artists",
                Some(json!({"name": name, "sort_name": sort_name})),
            )
            .await,
    )
    .await)
}

async fn release(browser: &mut Browser, title: Value, artists: &[i64], extra: Value) -> i64 {
    let entries: Vec<Value> = artists
        .iter()
        .enumerate()
        .map(|(i, artist)| {
            let join = if i + 1 < artists.len() { " & " } else { "" };
            json!({"artist_id": artist, "join_phrase": join})
        })
        .collect();
    let mut body = json!({"title": title, "artist_credit": {"entries": entries}});
    for (key, value) in extra.as_object().unwrap() {
        body[key] = value.clone();
    }
    id(&created(browser.post("/api/releases", Some(body)).await).await)
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn search_ranks_exact_then_prefix_then_substring_then_similar(pool: PgPool) {
    let (_, mut browser) = signed_in(&pool, "kim").await;
    let someone = artist(&mut browser, json!({"original": "Someone"}), "Someone").await;
    for title in [
        "Lov",
        "Glove Box",
        "Live Love",
        "Lovers Rock",
        "Love",
        "Hate",
    ] {
        release(
            &mut browser,
            json!({"original": title}),
            &[someone],
            json!({}),
        )
        .await;
    }
    let page = ok(browser.get("/api/releases?q=LOVE").await);
    assert_eq!(
        titles(&page, "releases"),
        ["Love", "Lovers Rock", "Live Love", "Glove Box", "Lov"]
    );
    assert_eq!(page["total"], 5);
    // Relevance is best first whatever the order; other sorts apply to the
    // matches.
    let page = ok(browser.get("/api/releases?q=love&order=desc").await);
    assert_eq!(titles(&page, "releases")[0], "Love");
    let page = ok(browser
        .get("/api/releases?q=love&sort=title&order=desc")
        .await);
    assert_eq!(
        titles(&page, "releases"),
        ["Lovers Rock", "Love", "Lov", "Live Love", "Glove Box"]
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn search_ignores_case_and_accents_and_finds_every_name_form(pool: PgPool) {
    let (_, mut browser) = signed_in(&pool, "kim").await;
    let onuki = artist(
        &mut browser,
        json!({"original": "大貫妙子", "variants": [{"tag": "ja-Latn", "value": "Taeko Ōnuki"}]}),
        "Ōnuki, Taeko",
    )
    .await;
    let utada = artist(
        &mut browser,
        json!({"original": "宇多田ヒカル", "variants": [{"tag": "ja-Latn", "value": "Hikaru Utada"}]}),
        "Utada, Hikaru",
    )
    .await;
    let hatsukoi = release(
        &mut browser,
        json!({"original": "初恋", "variants": [{"tag": "ja-Latn", "value": "Hatsukoi"}]}),
        &[utada],
        json!({"catalogue_number": "TYCT-60101", "barcode": "4988031270000"}),
    )
    .await;
    let fantome = release(
        &mut browser,
        json!({"original": "Fantôme"}),
        &[utada],
        json!({"catalogue_number": "TYCT-60100"}),
    )
    .await;
    let sunshower = release(
        &mut browser,
        json!({"original": "SUNSHOWER"}),
        &[onuki],
        json!({}),
    )
    .await;
    // Credited under another name, which is searched too.
    let credited = id(&created(
        browser
            .post(
                "/api/releases",
                Some(json!({
                    "title": {"original": "Pure Acoustic"},
                    "artist_credit": {"entries": [{
                        "artist_id": onuki,
                        "credited_name": {"original": "大貫妙子 with Strings", "variants": [{"tag": "ja-Latn", "value": "Ōnuki Taeko with Strings"}]},
                    }]},
                })),
            )
            .await,
    )
    .await);

    let ids = |page: &Value| -> Vec<i64> { items(page, "releases").iter().map(id).collect() };
    for (query, expected) in [
        // The romanised Variant only: the Original is in kanji.
        ("hatsukoi", vec![hatsukoi]),
        ("HATSUKOI", vec![hatsukoi]),
        ("hatsukio", vec![hatsukoi]),
        // The Original.
        ("初恋", vec![hatsukoi]),
        // Accents and case, either way round.
        ("fantome", vec![fantome]),
        ("FANTÔME", vec![fantome]),
        ("sunshower", vec![sunshower]),
        // The Artist's name, its Variant and its sort name; a credited name.
        ("宇多田", vec![fantome, hatsukoi]),
        ("utada hikaru", vec![fantome, hatsukoi]),
        ("onuki", vec![credited, sunshower]),
        ("with strings", vec![credited]),
        // Catalogue numbers and barcodes, ignoring case and punctuation.
        ("tyct60101", vec![hatsukoi]),
        ("TYCT-6010", vec![fantome, hatsukoi]),
        ("4988031270000", vec![hatsukoi]),
        ("4988 0312", vec![hatsukoi]),
        // LIKE's wildcards are themselves.
        ("%", vec![]),
        ("_", vec![]),
    ] {
        let page = ok(browser
            .get(&format!("/api/releases?q={}&sort=title", urlencode(query)))
            .await);
        assert_eq!(ids(&page), expected, "{query}");
        assert_eq!(page["total"], expected.len(), "{query}");
    }
    // Exact catalogue number first, then the one it is a prefix of.
    let page = ok(browser.get("/api/releases?q=tyct-60100").await);
    assert_eq!(ids(&page), [fantome]);
    // Short codes aren't searched as codes: "60" would match every one.
    let page = ok(browser.get("/api/releases?q=60").await);
    assert!(ids(&page).is_empty());

    // Artists are searched ignoring accents too.
    let page = ok(browser.get("/api/artists?q=ONUKI").await);
    assert_eq!(page["artists"][0]["id"], onuki);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn search_finds_a_release_by_its_title_and_artist_together(pool: PgPool) {
    let (_, mut browser) = signed_in(&pool, "kim").await;
    let mina = artist(
        &mut browser,
        json!({"original": "Mina Kurosawa"}),
        "Kurosawa, Mina",
    )
    .await;
    let other = artist(
        &mut browser,
        json!({"original": "Léa Müller"}),
        "Müller, Léa",
    )
    .await;
    let utada = artist(
        &mut browser,
        json!({"original": "宇多田ヒカル", "variants": [{"tag": "ja-Latn", "value": "Hikaru Utada"}]}),
        "Utada, Hikaru",
    )
    .await;
    let plain = |title: &str| json!({"original": title});
    let lanterns = release(&mut browser, plain("Paper Lanterns"), &[mina], json!({})).await;
    // Only the title's words, or only the artist's.
    let same_title = release(&mut browser, plain("Paper Lanterns"), &[other], json!({})).await;
    let same_artist = release(&mut browser, plain("Glass Rivers"), &[mina], json!({})).await;
    let fantome = release(&mut browser, plain("Fantôme"), &[other], json!({})).await;
    let hatsukoi = release(
        &mut browser,
        json!({"original": "初恋", "variants": [{"tag": "ja-Latn", "value": "Hatsukoi"}]}),
        &[utada],
        json!({}),
    )
    .await;
    // Credited to two, one of them under another name.
    let duet = id(&created(
        browser
            .post(
                "/api/releases",
                Some(json!({
                    "title": plain("Tidewater"),
                    "artist_credit": {"entries": [
                        {"artist_id": mina, "credited_name": {"original": "The Kurosawa Trio"},
                         "join_phrase": " & "},
                        {"artist_id": utada},
                    ]},
                })),
            )
            .await,
    )
    .await);

    let found = async |browser: &mut Browser, query: &str| {
        let page = ok(browser
            .get(&format!("/api/releases?q={}", urlencode(query)))
            .await);
        let ids: Vec<i64> = items(&page, "releases").iter().map(id).collect();
        assert_eq!(page["total"], ids.len(), "{query}");
        for release in items(&page, "releases") {
            assert_eq!(release["matched"], json!([]), "{query}");
        }
        ids
    };
    for (query, expected) in [
        ("paper lanterns mina kurosawa", vec![lanterns]),
        ("mina kurosawa paper lanterns", vec![lanterns]),
        ("Kurosawa, Mina - Paper Lanterns", vec![lanterns]),
        ("lanterns kurosawa", vec![lanterns]),
        // As it is typed.
        ("paper lant kuros", vec![lanterns]),
        // Accents left out, or added.
        ("fantome lea muller", vec![fantome]),
        ("MÜLLER FANTÔMÉ", vec![fantome]),
        // Through Variants, and one of each. The artist's name is most of
        // the search, so it finds their other Release too, further down.
        ("hatsukoi utada hikaru", vec![hatsukoi, duet]),
        ("初恋 宇多田ヒカル", vec![hatsukoi, duet]),
        ("初恋　utada", vec![hatsukoi, duet]),
        // One word slightly misspelt: short or long, title or name.
        ("papper lanterns mina kurosawa", vec![lanterns]),
        ("paper lantrens mina kurosawa", vec![lanterns]),
        ("paper lanterns mina kurasawa", vec![lanterns]),
        ("fantome lea mueller", vec![fantome]),
        // Both of a credit's Artists, and a credited name.
        ("tidewater kurosawa utada", vec![duet]),
        ("trio tidewater", vec![duet]),
        // Nothing has every word.
        ("glass rivers lea muller", vec![]),
        ("paper lanterns hikaru utada", vec![]),
        ("mina kurosawa hatsukoi deluxe", vec![]),
        // No space, no words to tell apart.
        ("初恋宇多田ヒカル", vec![]),
        // LIKE's wildcards are themselves.
        ("lanterns% %kurosawa 100%_", vec![]),
    ] {
        assert_eq!(found(&mut browser, query).await, expected, "{query}");
    }

    // A form that has the whole search ranks above, one merely similar to
    // it below.
    let whole = release(
        &mut browser,
        plain("A Tribute to Paper Lanterns Mina"),
        &[other],
        json!({}),
    )
    .await;
    assert_eq!(
        found(&mut browser, "paper lanterns mina").await,
        [whole, lanterns, same_title]
    );
    // Some of the title's words and some of the artist's are enough.
    assert_eq!(found(&mut browser, "rivers mina").await, [same_artist]);

    // The Copies are found alike, and "all that match" is what the list has.
    let collection = id(&created(
        browser
            .post("/api/collections", Some(json!({"name": "Shelf"})))
            .await,
    )
    .await);
    for release in [lanterns, same_title] {
        created(
            browser
                .post(
                    "/api/copies",
                    Some(json!({"release_id": release, "collection_id": collection})),
                )
                .await,
        )
        .await;
    }
    let query = "kurosawa lanterns";
    let page = ok(browser
        .get(&format!("/api/copies?q={}", urlencode(query)))
        .await);
    assert_eq!(page["total"], 1);
    assert_eq!(page["copies"][0]["release"]["id"], lanterns);
    let user = auth::sign_in(
        &pool,
        &Identity {
            issuer: "https://idp.example.test".to_owned(),
            subject: "kim".to_owned(),
            name: "kim".to_owned(),
            email: None,
        },
    )
    .await
    .unwrap();
    let params = serde_json::from_value(json!({"q": query})).unwrap();
    let every = discurator_server::listing::release_ids(&pool, &user, params)
        .await
        .unwrap();
    assert_eq!(every, [lanterns]);
}

/// What `matched` says of each item of a search: `(field, medium position,
/// the Track's title or the Medium's)`.
fn matched_of(item: &Value) -> Vec<(String, i64, String)> {
    release_of(item)["matched"]
        .as_array()
        .unwrap_or_else(|| panic!("no matched in {item}"))
        .iter()
        .map(|found| {
            let title = if found["track"].is_null() {
                &found["medium_title"]
            } else {
                &found["track"]["title"]
            };
            (
                found["field"].as_str().unwrap().to_owned(),
                found["medium_position"].as_i64().unwrap(),
                title["original"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn search_finds_releases_by_their_media_and_tracks(pool: PgPool) {
    let (_, mut browser) = signed_in(&pool, "kim").await;
    let someone = artist(&mut browser, json!({"original": "Someone"}), "Someone").await;
    let utada = artist(
        &mut browser,
        json!({"original": "宇多田ヒカル", "variants": [{"tag": "ja-Latn", "value": "Hikaru Utada"}]}),
        "Utada, Hikaru",
    )
    .await;
    let track = |title: Value| json!({"position": 1, "title": title});
    let album = release(
        &mut browser,
        json!({"original": "Album One"}),
        &[someone],
        json!({"media": [
            {"position": 1, "tracks": [
                {"position": 1, "title": {"original": "Yesterday Once More"}},
                // Found only by its romanised Variant.
                {"position": 2, "title": {"original": "初恋", "variants": [{"tag": "ja-Latn", "value": "Hatsukoi"}]}},
            ]},
            {"position": 2, "title": {"original": "Bonus Disc"}, "tracks": [
                {"position": 1, "title": {"original": "Moonlight"}, "artist_credit": {"entries": [
                    {"artist_id": someone, "join_phrase": " feat. "},
                    {"artist_id": utada},
                ]}},
            ]},
        ]}),
    )
    .await;
    // Titled what the album has a Track called.
    let single = release(
        &mut browser,
        json!({"original": "初恋", "variants": [{"tag": "ja-Latn", "value": "Hatsukoi"}]}),
        &[someone],
        json!({"media": [{"position": 1, "tracks": [track(json!({"original": "Hatsukoi"}))]}]}),
    )
    .await;
    // Seven Tracks that start with the search.
    let remixes = release(
        &mut browser,
        json!({"original": "Remixes"}),
        &[someone],
        json!({"media": [{"position": 1, "tracks": (1..=7).map(|n| json!({
            "position": n, "title": {"original": format!("Hatsukoi Remix {n}")},
        })).collect::<Vec<_>>()}]}),
    )
    .await;
    // Starts with a song the album has as its exact title.
    let live = release(
        &mut browser,
        json!({"original": "Yesterday Once More (Live)"}),
        &[someone],
        json!({}),
    )
    .await;
    let collection = id(&created(
        browser
            .post("/api/collections", Some(json!({"name": "CDs"})))
            .await,
    )
    .await);
    let mut album_copies = vec![];
    for release_id in [album, album, single] {
        let copy = created(
            browser
                .post(
                    "/api/copies",
                    Some(json!({"collection_id": collection, "release_id": release_id})),
                )
                .await,
        )
        .await;
        if release_id == album {
            album_copies.push(id(&copy));
        }
    }

    let ids = |page: &Value, list: &str| -> Vec<i64> {
        items(page, list)
            .iter()
            .map(|item| id(release_of(item)))
            .collect()
    };
    let track_title = |medium, title: &str| ("track_title".to_owned(), medium, title.to_owned());

    // A Track's title.
    let page = ok(browser.get("/api/releases?q=yesterday%20once").await);
    assert_eq!(ids(&page, "releases"), [live, album]);
    assert_eq!(matched_of(&items(&page, "releases")[0]), []);
    assert_eq!(
        matched_of(&items(&page, "releases")[1]),
        [track_title(1, "Yesterday Once More")]
    );
    // How well it matches counts first: the album's Track is the search
    // itself, the live Release's title only starts with it.
    let page = ok(browser.get("/api/releases?q=yesterday%20once%20more").await);
    assert_eq!(ids(&page, "releases"), [album, live]);

    // A Track's romanised Variant. The single's own title is the search,
    // so it comes before the album, whose Track is; the single's Track is
    // the search too, but its title already ranks it, so `matched` is
    // empty. The remixes only start with it, and say five of their seven.
    let page = ok(browser.get("/api/releases?q=HATSUKOI").await);
    assert_eq!(ids(&page, "releases"), [single, album, remixes]);
    assert_eq!(page["total"], 3);
    let releases = items(&page, "releases");
    assert_eq!(matched_of(&releases[0]), []);
    assert_eq!(matched_of(&releases[1]), [track_title(1, "初恋")]);
    assert_eq!(
        matched_of(&releases[2]),
        (1..=5)
            .map(|n| track_title(1, &format!("Hatsukoi Remix {n}")))
            .collect::<Vec<_>>()
    );
    // Paging counts Releases, not the Tracks that found them.
    for (offset, expected) in [(0, single), (1, album), (2, remixes)] {
        let page = ok(browser
            .get(&format!("/api/releases?q=hatsukoi&limit=1&offset={offset}"))
            .await);
        assert_eq!(ids(&page, "releases"), [expected]);
        assert_eq!(page["total"], 3);
    }
    let page = ok(browser.get("/api/copies?q=hatsukoi&limit=2").await);
    assert_eq!(page["total"], 3);
    assert_eq!(ids(&page, "copies")[0], single);

    // A Medium's title.
    let page = ok(browser.get("/api/releases?q=bonus%20disc").await);
    assert_eq!(ids(&page, "releases"), [album]);
    assert_eq!(
        matched_of(&items(&page, "releases")[0]),
        [("medium_title".to_owned(), 2, "Bonus Disc".to_owned())]
    );
    assert!(items(&page, "releases")[0]["matched"][0]["track"].is_null());

    // A Track's own Artist credit, by the name's Variant and by the
    // Original; the Track says who it is credited to.
    for query in ["hikaru%20utada", "宇多田"] {
        let page = ok(browser.get(&format!("/api/releases?q={query}")).await);
        assert_eq!(ids(&page, "releases"), [album], "{query}");
        let found = &items(&page, "releases")[0]["matched"][0];
        assert_eq!(found["field"], "track_artist_credit");
        assert_eq!(found["track"]["title"]["original"], "Moonlight");
        assert_eq!(
            found["track"]["artist_credit"]["original"],
            "Someone feat. 宇多田ヒカル"
        );
        assert_eq!(found["medium_title"]["original"], "Bonus Disc");
    }

    // The Copies of a Release found by a Track, saying which Track.
    let page = ok(browser.get("/api/copies?q=moonlight").await);
    let copies: Vec<i64> = items(&page, "copies").iter().map(id).collect();
    assert_eq!(copies.len(), 2);
    assert!(album_copies.iter().all(|copy| copies.contains(copy)));
    assert_eq!(
        matched_of(&items(&page, "copies")[0]),
        [track_title(2, "Moonlight")]
    );

    // Without a search, nothing matched anything.
    for url in ["/api/releases", "/api/copies"] {
        let page = ok(browser.get(url).await);
        let list = if url.ends_with("copies") {
            "copies"
        } else {
            "releases"
        };
        for item in items(&page, list) {
            assert!(release_of(item).get("matched").is_none(), "{item}");
        }
    }
}

/// Labels and Genres (#1231), by the whole search anywhere in the name,
/// without regard to case and accents, after what the search is the title
/// of.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn search_finds_releases_by_their_labels_and_genres(pool: PgPool) {
    let (_, mut browser) = signed_in(&pool, "kim").await;
    let someone = artist(&mut browser, json!({"original": "Someone"}), "Someone").await;
    let mut made = vec![];
    for (title, extra) in [
        (
            "Zebra",
            json!({"labels": [{"label": "Universal"}, {"label": "Éditions Mégo"}],
                   "genres": ["Électronique", "Hip Hop"]}),
        ),
        (
            "Aardvark",
            json!({"labels": [{"label": "Mego", "catalogue_number": "MEGO 1"}],
                   "genres": ["Rock"]}),
        ),
        (
            "Trip",
            json!({"media": [{"position": 1, "tracks": [
                {"position": 1, "title": {"original": "Hip Hop Hooray"}},
            ]}]}),
        ),
        ("Pop Rocks", json!({"genres": ["Pop"]})),
        ("Plain", json!({})),
    ] {
        made.push(release(&mut browser, json!({"original": title}), &[someone], extra).await);
    }
    let [zebra, aardvark, trip, pop_rocks, _] = made[..] else {
        unreachable!()
    };
    let collection = id(&created(
        browser
            .post("/api/collections", Some(json!({"name": "CDs"})))
            .await,
    )
    .await);
    for release_id in &made {
        created(
            browser
                .post(
                    "/api/copies",
                    Some(json!({"collection_id": collection, "release_id": release_id})),
                )
                .await,
        )
        .await;
    }

    for (query, expected) in [
        // A Label that isn't the main one, and part of a name.
        ("editions mego", vec![zebra]),
        ("ÉDITIONS", vec![zebra]),
        // The catalogue number is a better match than the Label's name.
        ("mego", vec![aardvark, zebra]),
        ("electronique", vec![zebra]),
        ("tronique", vec![zebra]),
        // A title with it before the Genre, though its own title is later.
        ("rock", vec![pop_rocks, aardvark]),
        // A Track's title before the Genre; the Genre isn't its neighbour's.
        ("hip hop", vec![trip, zebra]),
        ("electronique hip", vec![]),
        // One slip finds no Label or Genre.
        ("universel", vec![]),
        ("pop", vec![pop_rocks]),
    ] {
        for list in ["releases", "copies"] {
            let page = ok(browser
                .get(&format!("/api/{list}?q={}", urlencode(query)))
                .await);
            let found: Vec<i64> = items(&page, list)
                .iter()
                .map(|item| id(release_of(item)))
                .collect();
            assert_eq!(found, expected, "{list}: {query}");
            assert_eq!(page["total"], expected.len(), "{list}: {query}");
        }
    }
    // The Release's own Label or Genre is the reason, so no Track is named.
    let page = ok(browser.get("/api/releases?q=hip%20hop").await);
    assert_eq!(matched_of(&page["releases"][0]).len(), 1);
    assert_eq!(page["releases"][1]["matched"], json!([]));

    // Changed, it is found by the new name and not by the old.
    let mut input = ok(browser.get(&format!("/api/releases/{aardvark}")).await);
    input["genres"] = json!(["Schlager"]);
    let input = json!({
        "title": input["title"],
        "artist_credit": {"entries": [{"artist_id": someone, "join_phrase": ""}]},
        "labels": [{"label": "Ariola"}],
        "genres": input["genres"],
    });
    ok(browser
        .put(&format!("/api/releases/{aardvark}"), input)
        .await);
    for (query, total) in [("schlager", 1), ("ariola", 1), ("rock", 1), ("mego", 1)] {
        let page = ok(browser.get(&format!("/api/releases?q={query}")).await);
        assert_eq!(page["total"], total, "{query}");
    }
}

/// What only the Copy has (#1231): its Collection, its Location and those
/// above that, and its notes. Who may see it is
/// `user_groups::the_filter_says_nothing_of_copies_a_user_may_not_see`.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn search_finds_copies_by_their_collection_location_and_notes(pool: PgPool) {
    let (_, mut browser) = signed_in(&pool, "kim").await;
    let someone = artist(&mut browser, json!({"original": "Someone"}), "Someone").await;
    let first = release(
        &mut browser,
        json!({"original": "First"}),
        &[someone],
        json!({}),
    )
    .await;
    let second = release(
        &mut browser,
        json!({"original": "Cellar Door"}),
        &[someone],
        json!({}),
    )
    .await;
    let mut collections = vec![];
    for name in ["Musique d'été", "Vinyl"] {
        collections.push(id(&created(
            browser
                .post("/api/collections", Some(json!({"name": name})))
                .await,
        )
        .await));
    }
    let mut locations: Vec<i64> = vec![];
    for (name, parent) in [
        ("Känguru room", None),
        ("Shelf 1", Some(0)),
        ("Box A", Some(1)),
        ("Cellar", None),
    ] {
        let parent = parent.map(|at: usize| locations[at]);
        locations.push(id(&created(
            browser
                .post(
                    "/api/locations",
                    Some(json!({"name": name, "parent_id": parent, "notes": "damp"})),
                )
                .await,
        )
        .await));
    }
    let mut copies = vec![];
    for (collection, release_id, location, notes) in [
        (0, first, Some(2), Some("Signé: 100% mint")),
        (0, first, None, None),
        (1, first, Some(0), Some("from\nTurku")),
        (1, first, Some(3), None),
        (1, second, None, None),
    ] {
        copies.push(id(&created(
            browser
                .post(
                    "/api/copies",
                    Some(json!({
                        "collection_id": collections[collection],
                        "release_id": release_id,
                        "location_id": location.map(|at: usize| locations[at]),
                        "notes": notes,
                    })),
                )
                .await,
        )
        .await));
    }
    for (query, expected) in [
        // Notes, on any line, taken as they are: `%` is no wildcard.
        ("signe", vec![0]),
        ("turku", vec![2]),
        ("100%", vec![0]),
        ("1%", vec![]),
        // The Collection, all its Copies.
        ("d'ete", vec![0, 1]),
        // The Location, with everything under it; its own notes aren't a
        // Copy's.
        ("kanguru", vec![0, 2]),
        ("box a", vec![0]),
        ("damp", vec![]),
        // A Release so titled first, then the Copies kept there.
        ("cellar", vec![4, 3]),
        // The Release finds every Copy of it.
        ("first", vec![0, 1, 2, 3]),
    ] {
        let page = ok(browser
            .get(&format!("/api/copies?q={}", urlencode(query)))
            .await);
        let found: Vec<i64> = items(&page, "copies").iter().map(id).collect();
        let expected: Vec<i64> = expected.into_iter().map(|at: usize| copies[at]).collect();
        assert_eq!(found, expected, "{query}");
        assert_eq!(page["total"], expected.len(), "{query}");
    }
    // Together with the other filters.
    for (filter, expected) in [
        (format!("q=kanguru&collection_id={}", collections[1]), 1),
        (format!("q=turku&collection_id={}", collections[0]), 0),
        (format!("q=vinyl&location_id={}", locations[3]), 1),
    ] {
        assert_eq!(total(&mut browser, "", &filter).await, expected, "{filter}");
    }
}

fn urlencode(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'~' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn artist_credits_sort_by_their_sort_names_in_order(pool: PgPool) {
    let (_, mut browser) = signed_in(&pool, "kim").await;
    let beatles = artist(
        &mut browser,
        json!({"original": "The Beatles"}),
        "Beatles, The",
    )
    .await;
    let abba = artist(&mut browser, json!({"original": "ABBA"}), "ABBA").await;
    let ono = artist(&mut browser, json!({"original": "Yoko Ono"}), "Ono, Yoko").await;
    // Inserted out of order; by one Artist, they go by date, then title.
    for (title, credit, date) in [
        ("Double Fantasy", vec![ono, beatles], Value::Null),
        ("Help!", vec![beatles], json!("1965")),
        ("Waterloo", vec![abba], json!("1974")),
        ("Abbey Road", vec![beatles], json!("1969")),
        ("Arrival", vec![abba], json!("1976")),
        ("Ring", vec![abba, ono], json!("1980")),
        ("Rubber Soul", vec![beatles], json!("1965")),
    ] {
        release(
            &mut browser,
            json!({"original": title}),
            &credit,
            json!({"date": date}),
        )
        .await;
    }
    let page = ok(browser.get("/api/releases?sort=artist").await);
    assert_eq!(
        titles(&page, "releases"),
        [
            "Waterloo",
            "Arrival",
            "Ring",
            "Help!",
            "Rubber Soul",
            "Abbey Road",
            "Double Fantasy"
        ]
    );
    // Descending reverses the Artists, not the order within one.
    let page = ok(browser.get("/api/releases?sort=artist&order=desc").await);
    assert_eq!(
        titles(&page, "releases"),
        [
            "Double Fantasy",
            "Help!",
            "Rubber Soul",
            "Abbey Road",
            "Ring",
            "Waterloo",
            "Arrival"
        ]
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn copies_in_every_visible_collection_are_listed(pool: PgPool) {
    let (_, mut kim) = signed_in(&pool, "kim").await;
    let (sam_id, _) = signed_in(&pool, "sam").await;
    let someone = artist(&mut kim, json!({"original": "Someone"}), "Someone").await;
    let first = release(&mut kim, json!({"original": "B"}), &[someone], json!({})).await;
    let second = release(&mut kim, json!({"original": "A"}), &[someone], json!({})).await;
    let mine = id(&created(
        kim.post("/api/collections", Some(json!({"name": "CDs"})))
            .await,
    )
    .await);
    let theirs = id(&created(
        kim.post(
            "/api/collections",
            Some(json!({"name": "CDs", "owner_id": sam_id})),
        )
        .await,
    )
    .await);
    let mut copies = vec![];
    for (collection, release) in [(mine, first), (theirs, second), (mine, second)] {
        copies.push(id(&created(
            kim.post(
                "/api/copies",
                Some(json!({"collection_id": collection, "release_id": release})),
            )
            .await,
        )
        .await));
    }
    let ids = |page: &Value| -> Vec<i64> { items(page, "copies").iter().map(id).collect() };

    // Household access: Sam's Collection is Kim's to see. By title, then by
    // when the Copy was added.
    let page = ok(kim.get("/api/copies").await);
    assert_eq!(ids(&page), [copies[1], copies[2], copies[0]]);
    assert_eq!(page["total"], 3);
    assert_eq!(page["copies"][0]["release"]["title"]["original"], "A");
    let page = ok(kim
        .get(&format!("/api/copies?collection_id={theirs}"))
        .await);
    assert_eq!(ids(&page), [copies[1]]);
    let page = ok(kim
        .get(&format!(
            "/api/copies?collection_id={theirs}&collection_id={mine}&sort=created_at&order=desc"
        ))
        .await);
    assert_eq!(ids(&page), [copies[2], copies[1], copies[0]]);
    // A Collection that doesn't exist holds nothing.
    let page = ok(kim.get("/api/copies?collection_id=999999").await);
    assert_eq!(page, json!({"copies": [], "total": 0}));
    // Past the end: no Copies, the same total.
    let page = ok(kim.get("/api/copies?offset=3").await);
    assert_eq!(page, json!({"copies": [], "total": 3}));
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_artist_credited_only_on_a_track_appears_on_its_release(pool: PgPool) {
    let (_, mut kim) = signed_in(&pool, "kim").await;
    let mina = artist(&mut kim, json!({"original": "黒沢美奈"}), "Kurosawa, Mina").await;
    let various = artist(&mut kim, json!({"original": "Various Artists"}), "Various").await;
    let hoshino = artist(&mut kim, json!({"original": "Hoshino Ensemble"}), "Hoshino").await;
    let credit = |entries: Value| json!({"entries": entries});
    let track = |position: i64, title: &str, artist_credit: Value| json!({"position": position, "title": {"original": title}, "artist_credit": artist_credit});
    release(
        &mut kim,
        json!({"original": "Shiokaze"}),
        &[mina],
        json!({"media": [{"position": 1, "tracks": [track(1, "Shiokaze", Value::Null)]}]}),
    )
    .await;
    // Her own, with a Track that credits her too: still only hers.
    release(
        &mut kim,
        json!({"original": "Yoake no Machi"}),
        &[mina],
        json!({"media": [{"position": 1, "tracks": [
            track(1, "Yoake", credit(json!([{"artist_id": mina, "join_phrase": " feat. "}, {"artist_id": hoshino}]))),
        ]}]}),
    )
    .await;
    let sampler = release(
        &mut kim,
        json!({"original": "Harbour Nights"}),
        &[various],
        json!({"media": [
            {"position": 1, "tracks": [
                track(1, "Opening", credit(json!([{"artist_id": hoshino}]))),
                track(2, "Kazaguruma", credit(json!([{"artist_id": mina}]))),
            ]},
            {"position": 2, "tracks": [
                track(1, "Kazaguruma (Live)", credit(json!([
                    {"artist_id": hoshino, "join_phrase": " feat. "},
                    {"artist_id": mina, "credited_name": {"original": "Mina K."}},
                ]))),
            ]},
        ]}),
    )
    .await;
    release(
        &mut kim,
        json!({"original": "Undertow"}),
        &[hoshino],
        json!({"media": [{"position": 1, "tracks": [track(1, "Undertow", credit(json!([{"artist_id": hoshino}])))]}]}),
    )
    .await;

    // By default, and as `release`: the Release's own credit.
    for role in ["", "&artist_role=release"] {
        let page = ok(kim
            .get(&format!("/api/releases?artist_id={mina}&sort=title{role}"))
            .await);
        assert_eq!(titles(&page, "releases"), ["Shiokaze", "Yoake no Machi"]);
        assert!(page["releases"][0]["matched"].is_null(), "{page}");
    }

    // As `track`: a Track credits her and the Release doesn't. Each says
    // which Tracks, in tracklist order.
    let page = ok(kim
        .get(&format!("/api/releases?artist_id={mina}&artist_role=track"))
        .await);
    assert_eq!(titles(&page, "releases"), ["Harbour Nights"]);
    assert_eq!(page["total"], 1);
    let item = &page["releases"][0];
    assert_eq!(
        matched_of(item),
        [
            ("track_artist_credit".to_owned(), 1, "Kazaguruma".to_owned()),
            (
                "track_artist_credit".to_owned(),
                2,
                "Kazaguruma (Live)".to_owned()
            ),
        ]
    );
    let live = &item["matched"][1]["track"]["artist_credit"]["entries"][1];
    assert_eq!(live["credited_name"]["original"], "Mina K.");

    // The Copy list takes it too.
    let collection = id(&created(
        kim.post("/api/collections", Some(json!({"name": "CDs"})))
            .await,
    )
    .await);
    created(
        kim.post(
            "/api/copies",
            Some(json!({"collection_id": collection, "release_id": sampler})),
        )
        .await,
    )
    .await;
    let page = ok(kim
        .get(&format!("/api/copies?artist_id={mina}&artist_role=track"))
        .await);
    assert_eq!(titles(&page, "copies"), ["Harbour Nights"]);
    assert_eq!(matched_of(&page["copies"][0]).len(), 2);
    // A search names what it found; the Tracks that credit her come too.
    let page = ok(kim
        .get(&format!(
            "/api/releases?artist_id={mina}&artist_role=track&q=opening"
        ))
        .await);
    let found: Vec<String> = matched_of(&page["releases"][0])
        .into_iter()
        .map(|m| m.2)
        .collect();
    assert_eq!(found, ["Opening", "Kazaguruma", "Kazaguruma (Live)"]);

    // Without an Artist, the role means nothing.
    assert_bad_request(
        &kim.get("/api/releases?artist_role=track").await,
        "artist_role",
    );
    assert_bad_request(
        &kim.get("/api/copies?artist_role=track").await,
        "artist_role",
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn releases_can_be_listed_from_some_collections(pool: PgPool) {
    let (_, mut kim) = signed_in(&pool, "kim").await;
    let (sam_id, _) = signed_in(&pool, "sam").await;
    let someone = artist(&mut kim, json!({"original": "Someone"}), "Someone").await;
    let a = release(&mut kim, json!({"original": "A"}), &[someone], json!({})).await;
    let b = release(&mut kim, json!({"original": "B"}), &[someone], json!({})).await;
    release(&mut kim, json!({"original": "C"}), &[someone], json!({})).await;
    let mine = id(&created(
        kim.post("/api/collections", Some(json!({"name": "CDs"})))
            .await,
    )
    .await);
    let theirs = id(&created(
        kim.post(
            "/api/collections",
            Some(json!({"name": "CDs", "owner_id": sam_id})),
        )
        .await,
    )
    .await);
    // Two Copies of A in one Collection list it once.
    for (collection, release) in [(mine, a), (mine, a), (theirs, b)] {
        created(
            kim.post(
                "/api/copies",
                Some(json!({"collection_id": collection, "release_id": release})),
            )
            .await,
        )
        .await;
    }
    let page = ok(kim.get("/api/releases?sort=title").await);
    assert_eq!(titles(&page, "releases"), ["A", "B", "C"]);
    let page = ok(kim
        .get(&format!("/api/releases?sort=title&collection_id={mine}"))
        .await);
    assert_eq!(titles(&page, "releases"), ["A"]);
    assert_eq!(page["total"], 1);
    let page = ok(kim
        .get(&format!(
            "/api/releases?sort=title&collection_id={mine}&collection_id={theirs}&artist_id={someone}"
        ))
        .await);
    assert_eq!(titles(&page, "releases"), ["A", "B"]);
    // A Collection that doesn't exist holds nothing.
    let page = ok(kim.get("/api/releases?collection_id=999999").await);
    assert_eq!(
        page,
        json!({"releases": [], "total": 0, "copies": [], "suggested_links": []})
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_copy_with_an_ungraded_disc_is_not_graded(pool: PgPool) {
    let (_, mut kim) = signed_in(&pool, "kim").await;
    let someone = artist(&mut kim, json!({"original": "Someone"}), "Someone").await;
    let release = id(&created(
        kim.post(
            "/api/releases",
            Some(json!({
                "title": {"original": "Double"},
                "artist_credit": {"entries": [{"artist_id": someone}]},
                "media": [
                    {"position": 1, "tracks": [{"position": 1, "title": {"original": "One"}}]},
                    {"position": 2, "tracks": [{"position": 1, "title": {"original": "Two"}}]},
                ],
            })),
        )
        .await,
    )
    .await);
    let media: Vec<i64> = ok(kim.get(&format!("/api/releases/{release}")).await)["media"]
        .as_array()
        .unwrap()
        .iter()
        .map(id)
        .collect();
    let cds = id(&created(
        kim.post("/api/collections", Some(json!({"name": "CDs"})))
            .await,
    )
    .await);
    // Each Copy's two Discs, and the media condition it shows.
    let graded = [
        ([Some("NM"), None], None),
        ([Some("NM"), Some("VG")], Some("VG")),
        ([None, None], None),
        ([Some("M"), Some("G")], Some("G")),
        ([None, Some("P")], None),
    ];
    let mut copies = vec![];
    for (discs, shown) in graded {
        let discs: Vec<Value> = media
            .iter()
            .zip(discs)
            .map(|(medium, grade)| json!({"medium_id": medium, "media_condition": grade}))
            .collect();
        let copy = created(
            kim.post(
                "/api/copies",
                Some(json!({"collection_id": cds, "release_id": release, "discs": discs})),
            )
            .await,
        )
        .await;
        assert_eq!(copy["media_condition"], json!(shown), "{copy}");
        copies.push(id(&copy));
    }
    let ids = |page: &Value| -> Vec<i64> { items(page, "copies").iter().map(id).collect() };
    let listed = |page: &Value| -> Vec<Value> {
        items(page, "copies")
            .iter()
            .map(|copy| copy["media_condition"].clone())
            .collect()
    };

    // The list shows what the Copy does.
    let page = ok(kim.get("/api/copies?sort=created_at").await);
    assert_eq!(ids(&page), copies);
    assert_eq!(
        listed(&page),
        graded.map(|(_, shown)| json!(shown)).to_vec()
    );

    // Filters on the condition leave out every Copy not graded, though
    // its graded Disc is in the range.
    for (query, expected) in [
        ("media_condition_min=P", vec![copies[3], copies[1]]),
        ("media_condition_min=VG", vec![copies[1]]),
        ("media_condition_max=NM", vec![copies[3], copies[1]]),
        ("media_condition_max=P", vec![]),
        ("media_graded=true", vec![copies[3], copies[1]]),
        ("media_graded=false", vec![copies[0], copies[2], copies[4]]),
        ("media_graded=false&media_condition_min=P", vec![]),
    ] {
        let page = ok(kim
            .get(&format!("/api/copies?{query}&sort=media_condition"))
            .await);
        assert_eq!(ids(&page), expected, "{query}");
        assert_eq!(page["total"], expected.len(), "{query}");
    }

    // Sorted by condition, Copies not graded come last either way, by
    // title and then id.
    let page = ok(kim.get("/api/copies?sort=media_condition").await);
    assert_eq!(
        ids(&page),
        [copies[3], copies[1], copies[0], copies[2], copies[4]]
    );
    let page = ok(kim.get("/api/copies?sort=media_condition&order=desc").await);
    assert_eq!(
        ids(&page),
        [copies[1], copies[3], copies[0], copies[2], copies[4]]
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn bad_parameters_are_refused(pool: PgPool) {
    let (_, mut browser) = signed_in(&pool, "kim").await;
    let many = (0..=100)
        .map(|i| format!("collection_id={i}"))
        .collect::<Vec<_>>()
        .join("&");
    for (url, needle) in [
        ("/api/releases?sort=location", "unknown variant"),
        ("/api/releases?sort=media_condition", "unknown variant"),
        ("/api/releases?location_id=1", "unknown field"),
        ("/api/releases?collection_id=one", "collection_id"),
        ("/api/releases?artist_role=guest", "unknown variant"),
        ("/api/copies?sort=popularity", "unknown variant"),
        ("/api/copies?colour=red", "unknown field"),
        ("/api/copies?collection_id=one", "collection_id"),
        (
            "/api/copies?media_condition_min=VG%2B&media_condition_max=G",
            "media_condition_min",
        ),
        (
            "/api/copies?sleeve_condition_min=M&sleeve_condition_max=P",
            "sleeve_condition_min",
        ),
        ("/api/copies?media_condition_min=Generic", "unknown variant"),
        ("/api/copies?sleeve_condition=Shiny", "unknown variant"),
        ("/api/copies?year_min=2000&year_max=1999", "first year"),
        ("/api/releases?year_min=0", "year_min"),
        ("/api/releases?year_max=10000", "year_max"),
        ("/api/releases?country=JPN", "country code"),
        ("/api/copies?limit=201", "limit"),
        ("/api/copies?offset=-1", "offset"),
    ] {
        assert_bad_request(&browser.get(url).await, needle);
    }
    assert_bad_request(
        &browser.get(&format!("/api/copies?{many}")).await,
        "more than 100 times",
    );
    assert_bad_request(
        &browser
            .get(&format!("/api/copies?q={}", "x".repeat(201)))
            .await,
        "longer than 200",
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn lists_need_a_signed_in_user(pool: PgPool) {
    let mut browser = Browser::new(support::app(pool.clone(), Auth::default()));
    for url in [
        "/api/copies",
        "/api/copies?q=x",
        "/api/copies/summary",
        "/api/releases?q=x",
    ] {
        let response = browser.get(url).await;
        assert_eq!(response.status, StatusCode::UNAUTHORIZED, "{url}");
        assert_eq!(response.body["code"], "unauthenticated");
    }
}

// --- On the seeded household ---

/// Every page of `url` (which has no `limit` or `offset`), 200 at a time:
/// the items' ids and the total each page gave.
async fn every_page(browser: &mut Browser, url: &str, list: &str) -> (Vec<Value>, i64) {
    let mut all = vec![];
    let mut total = None;
    loop {
        let separator = if url.contains('?') { '&' } else { '?' };
        let page = ok(browser
            .get(&format!("{url}{separator}limit=200&offset={}", all.len()))
            .await);
        let this_total = page["total"].as_i64().unwrap();
        assert_eq!(*total.get_or_insert(this_total), this_total);
        let items = items(&page, list);
        if items.is_empty() {
            break;
        }
        all.extend(items.iter().cloned());
    }
    (all, total.unwrap())
}

/// Whether `keys`, as SQL `expression` has them (with `k`, the key as
/// JSON), are in the order `direction` (`ASC` or `DESC`), unknown ones
/// last, as PostgreSQL orders them.
async fn assert_ordered(
    pool: &PgPool,
    what: &str,
    keys: Vec<Value>,
    expression: &str,
    direction: &str,
) {
    let sql = format!(
        "SELECT coalesce(array_agg(i ORDER BY {expression} {direction} NULLS LAST, i), '{{}}') \
         FROM jsonb_array_elements($1) WITH ORDINALITY AS u (k, i)"
    );
    let order: Vec<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(Value::Array(keys.clone()))
        .fetch_one(pool)
        .await
        .unwrap();
    let expected: Vec<i64> = (1..=keys.len() as i64).collect();
    assert_eq!(order, expected, "{what} out of order: {keys:?}");
}

/// The text of a JSON key, lower case.
const TEXT: &str = "lower(k #>> '{}')";
/// A JSON array of strings as a `text[]`, lower case; `NULL` for `null`.
const TEXTS: &str = "CASE WHEN jsonb_typeof(k) = 'array' THEN ARRAY(\
     SELECT lower(x) FROM jsonb_array_elements_text(k) WITH ORDINALITY AS y (x, o) ORDER BY o) END";

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_seeded_household_filters_by_every_field(pool: PgPool) {
    seed(&pool).await;
    let (_, mut browser) = signed_in(&pool, "kim").await;
    let all_copies = count(&pool, "SELECT count(*) FROM copies").await;
    let all_releases = count(&pool, "SELECT count(*) FROM releases").await;
    assert!(all_releases >= 3000 && all_copies >= 3000);

    let collections: Vec<i64> = sqlx::query_scalar("SELECT id FROM collections ORDER BY id")
        .fetch_all(&pool)
        .await
        .unwrap();
    let room: i64 = sqlx::query_scalar("SELECT id FROM locations WHERE name = 'Seed living room'")
        .fetch_one(&pool)
        .await
        .unwrap();
    let shelf: i64 =
        sqlx::query_scalar("SELECT id FROM locations WHERE parent_id = $1 AND name = 'Shelf 1'")
            .bind(room)
            .fetch_one(&pool)
            .await
            .unwrap();
    let (artist, catalogue_number, barcode): (i64, String, String) = sqlx::query_as(
        "SELECT e.artist_id, l.catalogue_number, r.barcode \
         FROM releases r JOIN artist_credit_entries e ON e.credit_id = r.artist_credit_id \
         JOIN release_labels l ON l.release_id = r.id AND l.position = 1 \
         WHERE l.catalogue_number IS NOT NULL AND r.barcode IS NOT NULL \
           AND EXISTS (SELECT 1 FROM copies c WHERE c.release_id = r.id) \
         ORDER BY r.id LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let catalogue_query = urlencode(&catalogue_number.to_lowercase().replace('-', " "));
    let (shelf_library, attic_library) = holdings_on_the_seed(&pool).await;
    // A Copy's media condition: its worst Disc's, unless one isn't graded.
    let worst = "(SELECT CASE WHEN count(*) = count(d.media_condition) \
                 THEN min(d.media_condition) END FROM discs d WHERE d.copy_id = c.id)";

    // Each filter's total against a count of its own, on both lists where
    // it applies. Each keeps some rows and drops others.
    let release_filters: Vec<(String, String)> = vec![
        (
            "genre=jazz".into(),
            "EXISTS (SELECT 1 FROM unnest(r.genres) g WHERE lower(g) = 'jazz')".into(),
        ),
        (
            "genre=Jazz&genre=SOUL".into(),
            "r.genres && ARRAY['Jazz', 'Soul']".into(),
        ),
        ("country=jp".into(), "r.country = 'JP'".into()),
        (
            "country=GB&country=xe".into(),
            "r.country IN ('GB', 'XE')".into(),
        ),
        ("year_min=1990".into(), "r.date >= '1990'".into()),
        ("year_max=1979".into(), "r.date < '1980'".into()),
        (
            "year_min=1990&year_max=1999".into(),
            "r.date >= '1990' AND r.date < '2000'".into(),
        ),
        (
            "label=rough%20trade".into(),
            "EXISTS (SELECT 1 FROM release_labels l WHERE l.release_id = r.id \
             AND l.label = 'Rough Trade')"
                .into(),
        ),
        (
            format!("catalogue_number={catalogue_query}"),
            format!(
                "EXISTS (SELECT 1 FROM release_labels l WHERE l.release_id = r.id \
                 AND l.catalogue_number = '{catalogue_number}')"
            ),
        ),
        (
            format!("barcode={barcode}"),
            format!("r.barcode = '{barcode}'"),
        ),
        (
            format!("artist_id={artist}"),
            format!(
                "EXISTS (SELECT 1 FROM artist_credit_entries e \
                 WHERE e.credit_id = r.artist_credit_id AND e.artist_id = {artist})"
            ),
        ),
        ("has_discogs=true".into(), "r.discogs_id IS NOT NULL".into()),
        ("has_discogs=false".into(), "r.discogs_id IS NULL".into()),
        (
            "has_musicbrainz=true".into(),
            "r.musicbrainz_id IS NOT NULL".into(),
        ),
        (
            "has_musicbrainz=false&genre=pop&country=JP".into(),
            "r.musicbrainz_id IS NULL AND 'Pop' = ANY (r.genres) AND r.country = 'JP'".into(),
        ),
        (
            "has_holdings=true".into(),
            "r.id IN (SELECT release_id FROM holdings)".into(),
        ),
        (
            "has_holdings=false".into(),
            "r.id NOT IN (SELECT release_id FROM holdings)".into(),
        ),
        (
            format!("media_library_id={attic_library}"),
            format!(
                "r.id IN (SELECT release_id FROM holdings WHERE media_library_id = {attic_library})"
            ),
        ),
        (
            format!("media_library_id={attic_library}&media_library_id={shelf_library}&genre=rock"),
            "r.id IN (SELECT release_id FROM holdings) AND 'Rock' = ANY (r.genres)".into(),
        ),
    ];
    for (query, condition) in &release_filters {
        let expected = count(
            &pool,
            &format!("SELECT count(*) FROM releases r WHERE {condition}"),
        )
        .await;
        assert!(
            0 < expected && expected < all_releases,
            "{query}: {expected}"
        );
        let page = ok(browser.get(&format!("/api/releases?{query}")).await);
        assert_eq!(page["total"], expected, "{query}");
    }
    let copy_filters: Vec<(String, String)> = release_filters
        .into_iter()
        .chain([
            (
                format!("collection_id={}", collections[0]),
                format!("c.collection_id = {}", collections[0]),
            ),
            (
                format!(
                    "collection_id={}&collection_id={}",
                    collections[0], collections[2]
                ),
                format!(
                    "c.collection_id IN ({}, {})",
                    collections[0], collections[2]
                ),
            ),
            (
                format!("location_id={room}"),
                format!(
                    "c.location_id IN (WITH RECURSIVE s (id) AS (SELECT {room}::bigint \
                     UNION SELECT l.id FROM locations l JOIN s ON l.parent_id = s.id) \
                     SELECT id FROM s)"
                ),
            ),
            (
                format!("location_id={shelf}&location_id={room}&sub_locations=false"),
                format!("c.location_id IN ({shelf}, {room})"),
            ),
            (
                "has_location=true".into(),
                "c.location_id IS NOT NULL".into(),
            ),
            ("has_location=false".into(), "c.location_id IS NULL".into()),
            (
                "media_condition_min=VG%2B".into(),
                format!("{worst} >= 'VG+'"),
            ),
            ("media_condition_max=G".into(), format!("{worst} <= 'G'")),
            (
                "media_condition_min=G%2B&media_condition_max=VG%2B".into(),
                format!("{worst} BETWEEN 'G+' AND 'VG+'"),
            ),
            ("media_graded=true".into(), format!("{worst} IS NOT NULL")),
            ("media_graded=false".into(), format!("{worst} IS NULL")),
            (
                "media_graded=false&has_location=false".into(),
                format!("{worst} IS NULL AND c.location_id IS NULL"),
            ),
            (
                "sleeve_condition_min=NM".into(),
                "c.sleeve_condition IN ('NM', 'M')".into(),
            ),
            (
                "sleeve_condition_max=F".into(),
                "c.sleeve_condition IN ('P', 'F')".into(),
            ),
            (
                "sleeve_condition=Generic&sleeve_condition=No%20Cover".into(),
                "c.sleeve_condition IN ('Generic', 'No Cover')".into(),
            ),
            (
                format!(
                    "collection_id={}&location_id={room}&media_condition_min=VG&genre=rock",
                    collections[0]
                ),
                format!(
                    "c.collection_id = {} AND {worst} >= 'VG' AND 'Rock' = ANY (r.genres) \
                     AND c.location_id IN (WITH RECURSIVE s (id) AS (SELECT {room}::bigint \
                     UNION SELECT l.id FROM locations l JOIN s ON l.parent_id = s.id) \
                     SELECT id FROM s)",
                    collections[0]
                ),
            ),
        ])
        .collect();
    for (query, condition) in &copy_filters {
        let expected = count(
            &pool,
            &format!(
                "SELECT count(*) FROM copies c JOIN releases r ON r.id = c.release_id \
                 WHERE {condition}"
            ),
        )
        .await;
        assert!(0 < expected && expected < all_copies, "{query}: {expected}");
        let page = ok(browser.get(&format!("/api/copies?{query}")).await);
        assert_eq!(page["total"], expected, "{query}");
    }

    // Spot checks of what the filters return, not only how many.
    let page = ok(browser
        .get("/api/copies?media_condition_min=NM&sleeve_condition=Generic&limit=200")
        .await);
    for copy in items(&page, "copies") {
        assert!(["NM", "M"].contains(&copy["media_condition"].as_str().unwrap()));
        assert_eq!(copy["sleeve_condition"], "Generic");
    }
    let page = ok(browser
        .get(&format!("/api/releases?catalogue_number={catalogue_query}"))
        .await);
    assert_eq!(page["releases"][0]["catalogue_number"], catalogue_number);

    // Each Copy names the libraries holding its Release, by name, once
    // each: a Release held twice in one library names it once.
    let (copies, _) = every_page(&mut browser, "/api/copies?has_holdings=true", "copies").await;
    assert!(!copies.is_empty() && (copies.len() as i64) < all_copies);
    let mut both = 0;
    for copy in &copies {
        let release = copy["release"]["id"].as_i64().unwrap();
        let expected: Vec<Value> = sqlx::query_as::<_, (i64, String)>(
            "SELECT DISTINCT l.id, l.name FROM holdings h \
             JOIN media_libraries l ON l.id = h.media_library_id \
             WHERE h.release_id = $1 ORDER BY l.name",
        )
        .bind(release)
        .fetch_all(&pool)
        .await
        .unwrap()
        .into_iter()
        .map(|(id, name)| json!({"id": id, "name": name}))
        .collect();
        assert_eq!(copy["media_libraries"], json!(expected), "{copy}");
        both += usize::from(expected.len() == 2);
    }
    assert!(both > 0);
    let page = ok(browser.get("/api/copies?has_holdings=false&limit=5").await);
    for copy in items(&page, "copies") {
        assert_eq!(copy["media_libraries"], json!([]));
    }
    let copy = id(&copies[0]);
    let alone = ok(browser.get(&format!("/api/copies/{copy}")).await);
    assert_eq!(alone["media_libraries"], copies[0]["media_libraries"]);
}

/// Two Media libraries on the seed ("Attic" and "Shelf"), holding some of
/// its Releases: every seventh in Attic, every fifth in Shelf (so some in
/// both), and every 35th twice in Shelf, side by side. Answers Shelf's id
/// and Attic's.
async fn holdings_on_the_seed(pool: &PgPool) -> (i64, i64) {
    sqlx::raw_sql(
        "INSERT INTO agents (name, can_rip, can_host_media_libraries, token_hash)
          VALUES ('Seed library host', false, true, decode('00', 'hex'));
          INSERT INTO media_libraries (name, agent_id, root_path, folder_pattern,
                                       medium_pattern, track_pattern)
          SELECT name, (SELECT id FROM agents WHERE name = 'Seed library host'), root,
                 '{album}', 'CD{disc}', '{track:02} - {title}'
          FROM (VALUES ('Shelf', '/srv/shelf'), ('Attic', '/srv/attic')) v (name, root);
          INSERT INTO holdings (release_id, media_library_id, number, folder)
          SELECT r.id, l.id, n, 'r' || r.id || ' ' || n
          FROM releases r CROSS JOIN media_libraries l CROSS JOIN generate_series(1, 2) n
          WHERE (l.name = 'Attic' AND r.id % 7 = 0 AND n = 1)
             OR (l.name = 'Shelf' AND r.id % 5 = 0 AND (n = 1 OR r.id % 35 = 0));",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query_as("SELECT (SELECT id FROM media_libraries WHERE name = 'Shelf'), (SELECT id FROM media_libraries WHERE name = 'Attic')")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_seeded_household_sorts_and_pages_by_every_key(pool: PgPool) {
    seed(&pool).await;
    let (_, mut browser) = signed_in(&pool, "kim").await;
    let paths: std::collections::HashMap<i64, Value> = ok(browser.get("/api/locations").await)
        .as_array()
        .unwrap()
        .iter()
        .map(|location| (id(location), location["path"].clone()))
        .collect();

    let collections: std::collections::HashMap<i64, Value> =
        ok(browser.get("/api/collections").await)
            .as_array()
            .unwrap()
            .iter()
            .map(|collection| (id(collection), collection["name"].clone()))
            .collect();
    // The seed says no release status.
    sqlx::query(
        "UPDATE releases SET status = (enum_range(NULL::release_status))[1 + id % 6] \
         WHERE id % 40 < 10",
    )
    .execute(&pool)
    .await
    .unwrap();

    // The first page of each order, both ways.
    for direction in ["asc", "desc"] {
        let sql_direction = direction.to_uppercase();
        for (sort, expression) in [
            ("title", TEXT),
            ("artist", TEXTS),
            ("date", TEXT),
            ("created_at", "(k #>> '{}')::timestamptz"),
            ("media_condition", "(k #>> '{}')::condition"),
            ("location", TEXTS),
            ("collection", TEXT),
            ("sleeve_condition", "(k #>> '{}')::sleeve_condition"),
            ("kind", TEXT),
        ] {
            let page = ok(browser
                .get(&format!(
                    "/api/copies?sort={sort}&order={direction}&limit=200"
                ))
                .await);
            let keys = items(&page, "copies")
                .iter()
                .map(|copy| match sort {
                    "title" => copy["release"]["title"]["original"].clone(),
                    "artist" => copy["release"]["artist_credit"]["entries"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|entry| entry["artist"]["sort_name"].clone())
                        .collect(),
                    "date" => copy["release"]["date"].clone(),
                    "location" => copy["location_id"]
                        .as_i64()
                        .map_or(Value::Null, |location| paths[&location].clone()),
                    "collection" => collections[&copy["collection_id"].as_i64().unwrap()].clone(),
                    key => copy[key].clone(),
                })
                .collect();
            assert_ordered(&pool, sort, keys, expression, &sql_direction).await;
        }
        for (sort, expression) in [
            ("title", TEXT),
            ("artist", TEXTS),
            ("date", TEXT),
            ("country", TEXT),
            ("status", TEXT),
            ("copies", "k::int"),
        ] {
            let page = ok(browser
                .get(&format!(
                    "/api/releases?sort={sort}&order={direction}&limit=200"
                ))
                .await);
            let keys = items(&page, "releases")
                .iter()
                .zip(items(&page, "copies"))
                .map(|(release, copies)| match sort {
                    "copies" => copies["count"].clone(),
                    "title" => release["title"]["original"].clone(),
                    "artist" => release["artist_credit"]["entries"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|entry| entry["artist"]["sort_name"].clone())
                        .collect(),
                    key => release[key].clone(),
                })
                .collect();
            assert_ordered(&pool, sort, keys, expression, &sql_direction).await;
        }
    }

    // Paging through a whole list, even an order with ties on almost every
    // row, gives every Copy once.
    let all = count(&pool, "SELECT count(*) FROM copies").await;
    for url in [
        "/api/copies?sort=media_condition",
        "/api/copies?sort=location&order=desc",
        "/api/copies?sort=artist",
        "/api/copies?sort=collection&order=desc",
        "/api/copies?sort=sleeve_condition&order=desc",
        "/api/copies?sort=rip_state",
        "/api/copies?q=yume",
    ] {
        let (copies, total) = every_page(&mut browser, url, "copies").await;
        let ids: HashSet<i64> = copies.iter().map(id).collect();
        assert_eq!(ids.len(), copies.len(), "{url} repeats Copies");
        assert_eq!(copies.len() as i64, total, "{url}");
        if !url.contains("q=") {
            assert_eq!(total, all, "{url}");
        }
    }
    for sort in ["date", "country", "copies", "rip_state"] {
        let url = format!("/api/releases?sort={sort}");
        let (releases, total) = every_page(&mut browser, &url, "releases").await;
        let ids: HashSet<i64> = releases.iter().map(id).collect();
        assert_eq!(ids.len() as i64, total, "{sort}");
        assert_eq!(total, count(&pool, "SELECT count(*) FROM releases").await);
    }
}

/// The sorts by rip state, kind, sleeve and counts (#1232), both ways, with
/// what has no value last in either.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn copies_releases_and_artists_sort_by_state_and_count(pool: PgPool) {
    let (_, mut kim) = signed_in(&pool, "kim").await;
    let mut artists = vec![];
    for name in ["Ana", "Ben", "Cleo", "Dora"] {
        artists.push(artist(&mut kim, json!({"original": name}), name).await);
    }
    let [ana, ben, cleo, dora] = artists[..] else {
        unreachable!()
    };
    // Ben is on a Track of two of Ana's and Cleo's, and Ana on one of hers.
    let media = |guest: i64| {
        json!({"media": [{"position": 1, "tracks": [
            {"position": 1, "title": {"original": "Guest"},
             "artist_credit": {"entries": [{"artist_id": guest}]}},
        ]}]})
    };
    let mut releases = vec![];
    for (title, by, guest) in [
        ("A", ana, ana),
        ("B", ana, ben),
        ("C", cleo, ben),
        ("D", cleo, ana),
        ("E", dora, dora),
    ] {
        releases.push(release(&mut kim, json!({"original": title}), &[by], media(guest)).await);
    }
    let mut collections = vec![];
    for name in ["Vinyl", "cds"] {
        let made = kim.post("/api/collections", Some(json!({"name": name})));
        collections.push(id(&created(made.await).await));
    }
    // Of E there is none.
    let mut copies = vec![];
    for (at, collection, kind, sleeve, verdict) in [
        (0, 0, "physical", Some("VG"), Some("suspect")),
        (0, 1, "physical", Some("No Cover"), Some("accurate")),
        (1, 1, "physical", Some("M"), None),
        (2, 1, "digital", None, None),
        (3, 0, "physical", None, Some("secure")),
        (3, 1, "physical", Some("Generic"), Some("suspect")),
        (3, 1, "digital", None, None),
    ] {
        let mut body = json!({
            "collection_id": collections[collection], "release_id": releases[at], "kind": kind,
        });
        if let Some(sleeve) = sleeve {
            body["sleeve_condition"] = json!(sleeve);
        }
        let copy = created(kim.post("/api/copies", Some(body)).await).await;
        if let Some(verdict) = verdict {
            sqlx::query(
                "INSERT INTO rips (disc_id, medium_id, drive_vendor, drive_model, read_offset, \
                 verdict, verification, log) \
                 SELECT id, medium_id, 'SMOKE', 'W', 6, $2::verdict, '{}', '' \
                 FROM discs WHERE copy_id = $1",
            )
            .bind(id(&copy))
            .bind(verdict)
            .execute(&pool)
            .await
            .unwrap();
        }
        copies.push(id(&copy));
    }

    // The Copies by their place above, those alike by title and then id.
    for (sort, ascending, descending) in [
        ("collection", [1, 2, 3, 5, 6, 0, 4], [0, 4, 1, 2, 3, 5, 6]),
        // The grades, then Generic, No Cover, and none, both ways.
        (
            "sleeve_condition",
            [0, 2, 5, 1, 3, 4, 6],
            [2, 0, 5, 1, 3, 4, 6],
        ),
        ("kind", [3, 6, 0, 1, 2, 4, 5], [0, 1, 2, 4, 5, 3, 6]),
        // Not ripped is the worst; a Digital Copy has no rip state.
        ("rip_state", [2, 0, 5, 4, 1, 3, 6], [1, 4, 0, 5, 2, 3, 6]),
    ] {
        for (order, expected) in [("asc", ascending), ("desc", descending)] {
            let page = ok(kim
                .get(&format!("/api/copies?sort={sort}&order={order}"))
                .await);
            let found: Vec<i64> = items(&page, "copies").iter().map(id).collect();
            assert_eq!(found, expected.map(|at| copies[at]), "{sort} {order}");
        }
    }
    // With the filter on the same state.
    let page = ok(kim
        .get("/api/copies?sort=rip_state&order=desc&rip_state=suspect&rip_state=not_ripped")
        .await);
    let found: Vec<i64> = items(&page, "copies").iter().map(id).collect();
    assert_eq!(found, [copies[0], copies[5], copies[2]]);

    // Releases, by the Copies the list counts: all, or one Collection's.
    let vinyl = format!("&collection_id={}", collections[0]);
    let cds = format!("&collection_id={}", collections[1]);
    for (scope, sort, ascending, descending) in [
        ("", "copies", "EBCAD", "DABCE"),
        ("", "rip_state", "BDACE", "ADBCE"),
        (&vinyl, "rip_state", "AD", "DA"),
        (&cds, "copies", "ABCD", "DABC"),
        (&cds, "rip_state", "BDAC", "ADBC"),
    ] {
        for (order, expected) in [("asc", ascending), ("desc", descending)] {
            let page = ok(kim
                .get(&format!("/api/releases?sort={sort}&order={order}{scope}"))
                .await);
            let found = titles(&page, "releases").concat();
            assert_eq!(found, expected, "{sort} {order}{scope}: {}", page["copies"]);
        }
    }

    // Artists, by the counts the list shows. Ripped is a share: Ana's is 1
    // of 3 Copies, Cleo's 1 of 4; Ben and Dora have no Copies, so none.
    for (scope, sort, ascending, descending) in [
        ("", "appears_on", "Cleo Dora Ana Ben", "Ben Ana Cleo Dora"),
        ("", "copies", "Ben Dora Ana Cleo", "Cleo Ana Ben Dora"),
        ("", "ripped", "Cleo Ana Ben Dora", "Ana Cleo Ben Dora"),
        (&vinyl, "copies", "Ana Cleo", "Ana Cleo"),
        (&vinyl, "ripped", "Ana Cleo", "Cleo Ana"),
        (&cds, "ripped", "Cleo Ana", "Ana Cleo"),
        ("&credited=any&q=an", "ripped", "Ana", "Ana"),
    ] {
        for (order, expected) in [("asc", ascending), ("desc", descending)] {
            let page = ok(kim
                .get(&format!("/api/artists?sort={sort}&order={order}{scope}"))
                .await);
            let names: Vec<&str> = page["artists"]
                .as_array()
                .unwrap()
                .iter()
                .map(|artist| artist["name"]["original"].as_str().unwrap())
                .collect();
            let shown = &page["counts"];
            assert_eq!(names.join(" "), expected, "{sort} {order}{scope}: {shown}");
        }
    }
    let page = ok(kim
        .get(&format!(
            "/api/artists?sort=appears_on&order=desc&credited=any{vinyl}"
        ))
        .await);
    assert_eq!(page["artists"][0]["name"]["original"], "Ana");
    assert_eq!(page["counts"][0]["appears_on"], 1);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_seeded_household_is_searched_by_variants_and_codes(pool: PgPool) {
    seed(&pool).await;
    let (_, mut browser) = signed_in(&pool, "kim").await;

    // A romanised title: found though the Original is in kanji, its exact
    // matches first.
    let (release, original, romaji): (i64, String, String) = sqlx::query_as(
        "SELECT r.id, t.original, v.value FROM releases r JOIN texts t ON t.id = r.title_id \
         JOIN text_variants v ON v.text_id = t.id WHERE v.tag = 'ja-Latn' ORDER BY r.id LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(!original.is_ascii());
    // Releases titled so; Tracks titled so rank them below those.
    let same_title = count(
        &pool,
        &format!(
            "SELECT count(*) FROM releases r JOIN text_variants v ON v.text_id = r.title_id \
             WHERE v.value = '{romaji}'"
        ),
    )
    .await;
    let query = urlencode(&romaji.to_lowercase());
    let page = ok(browser
        .get(&format!("/api/releases?q={query}&limit=200"))
        .await);
    let releases = items(&page, "releases");
    assert!(releases.iter().any(|found| id(found) == release));
    for (i, found) in releases.iter().enumerate() {
        let exact = found["title"]["variants"][0]["value"] == romaji.as_str();
        assert_eq!(exact, (i as i64) < same_title, "{i}: {found}");
    }
    let total = page["total"].as_i64().unwrap();
    assert!(total > same_title, "fuzzy matches too");
    // Its Copies are found the same way.
    let copies_of = count(
        &pool,
        &format!("SELECT count(*) FROM copies WHERE release_id = {release}"),
    )
    .await;
    let (copies, _) = every_page(&mut browser, &format!("/api/copies?q={query}"), "copies").await;
    assert_eq!(
        copies
            .iter()
            .filter(|copy| id(&copy["release"]) == release)
            .count() as i64,
        copies_of
    );

    // A catalogue number, as typed, and a barcode: that Release first.
    let (release, catalogue_number, barcode): (i64, String, String) = sqlx::query_as(
        "SELECT r.id, l.catalogue_number, r.barcode FROM releases r \
         JOIN release_labels l ON l.release_id = r.id AND l.position = 1 \
         WHERE l.catalogue_number IS NOT NULL AND r.barcode IS NOT NULL \
         ORDER BY r.id DESC LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    for query in [catalogue_number.to_lowercase().replace('-', ""), barcode] {
        let page = ok(browser
            .get(&format!("/api/releases?q={}", urlencode(&query)))
            .await);
        assert_eq!(page["releases"][0]["id"], release, "{query}");
    }

    // An Artist's romanised name, given name first, with its macron.
    let (artist, romaji): (i64, String) = sqlx::query_as(
        "SELECT a.id, v.value FROM artists a JOIN text_variants v ON v.text_id = a.name_id \
         WHERE v.value LIKE '%Ō%' ORDER BY a.id LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let credited = count(
        &pool,
        &format!(
            "SELECT count(*) FROM releases r WHERE EXISTS (SELECT 1 FROM artist_credit_entries e \
             WHERE e.credit_id = r.artist_credit_id AND e.artist_id = {artist})"
        ),
    )
    .await;
    let plain = romaji.replace('Ō', "O").to_lowercase();
    let page = ok(browser
        .get(&format!(
            "/api/releases?q={}&artist_id={artist}",
            urlencode(&plain)
        ))
        .await);
    assert_eq!(page["total"], credited, "{plain}");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_seeded_household_is_searched_by_media_and_tracks(pool: PgPool) {
    seed(&pool).await;
    let (_, mut browser) = signed_in(&pool, "kim").await;

    /// Every Release a search for `query` finds, with the total.
    async fn found(browser: &mut Browser, query: &str) -> (Vec<Value>, i64) {
        every_page(
            browser,
            &format!("/api/releases?q={}", urlencode(query)),
            "releases",
        )
        .await
    }

    // A Track's title (Original and romanised Variant), on a Release
    // whose title isn't it: the Release is found, saying which Track, and
    // every Copy of it is found too.
    let (release, track, original, romaji): (i64, i64, String, String) = sqlx::query_as(
        "SELECT m.release_id, tr.id, t.original, v.value \
         FROM tracks tr JOIN media m ON m.id = tr.medium_id JOIN releases r ON r.id = m.release_id \
         JOIN texts t ON t.id = tr.title_id JOIN text_variants v ON v.text_id = t.id \
         JOIN texts rt ON rt.id = r.title_id \
         WHERE v.tag = 'ja-Latn' AND rt.original <> t.original \
           AND EXISTS (SELECT 1 FROM copies c WHERE c.release_id = r.id) \
         ORDER BY tr.id LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let copies_of = count(
        &pool,
        &format!("SELECT count(*) FROM copies WHERE release_id = {release}"),
    )
    .await;
    for query in [original.clone(), romaji.to_lowercase()] {
        let (releases, total) = found(&mut browser, &query).await;
        assert_eq!(releases.len() as i64, total, "{query}");
        let ours = releases
            .iter()
            .find(|found| id(found) == release)
            .unwrap_or_else(|| panic!("{query} doesn't find {release}"));
        assert!(
            ours["matched"]
                .as_array()
                .unwrap()
                .iter()
                .any(|found| found["track"]["id"] == track),
            "{query}: {ours}"
        );
        // At least every Release with the title, or a Track with it.
        let exact = count(
            &pool,
            &format!(
                "SELECT count(DISTINCT r.id) FROM releases r \
                 JOIN media m ON m.release_id = r.id JOIN tracks tr ON tr.medium_id = m.id \
                 WHERE EXISTS (SELECT 1 FROM texts t WHERE t.id IN (r.title_id, tr.title_id) \
                     AND t.original = '{original}')"
            ),
        )
        .await;
        assert!(total >= exact, "{query}: {total} < {exact}");
        let (copies, _) = every_page(
            &mut browser,
            &format!("/api/copies?q={}", urlencode(&query)),
            "copies",
        )
        .await;
        assert_eq!(
            copies
                .iter()
                .filter(|copy| id(&copy["release"]) == release)
                .count() as i64,
            copies_of,
            "{query}"
        );
    }

    // A Medium's title, romanised: every Release with such a Medium, and
    // no other, since nothing else is called anything like it.
    let with_medium = count(
        &pool,
        "SELECT count(DISTINCT m.release_id) FROM media m \
         JOIN text_variants v ON v.text_id = m.title_id WHERE v.value = 'Tokuten-ban'",
    )
    .await;
    assert!(with_medium > 0);
    let (releases, total) = found(&mut browser, "tokuten-ban").await;
    assert_eq!(total, with_medium);
    for release in &releases {
        let matched = release["matched"].as_array().unwrap();
        assert_eq!(matched[0]["field"], "medium_title", "{release}");
        assert_eq!(matched[0]["medium_title"]["original"], "特典盤");
    }

    // An Artist credited on a Track only: their Releases include those.
    let (artist, name, release): (i64, String, i64) = sqlx::query_as(
        "SELECT a.id, t.original, m.release_id FROM tracks tr \
         JOIN media m ON m.id = tr.medium_id JOIN releases r ON r.id = m.release_id \
         JOIN artist_credit_entries e ON e.credit_id = tr.artist_credit_id AND e.position = 1 \
         JOIN artists a ON a.id = e.artist_id JOIN texts t ON t.id = a.name_id \
         WHERE NOT EXISTS (SELECT 1 FROM artist_credit_entries re \
             WHERE re.credit_id = r.artist_credit_id AND re.artist_id = a.id) \
         ORDER BY tr.id LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let (releases, _) = found(&mut browser, &name).await;
    let ours = releases
        .iter()
        .find(|found| id(found) == release)
        .unwrap_or_else(|| panic!("{name} ({artist}) doesn't find {release}"));
    assert!(
        ours["matched"]
            .as_array()
            .unwrap()
            .iter()
            .any(|found| found["field"] == "track_artist_credit"),
        "{ours}"
    );
}

// --- The summary ---

/// The list's total for `scope` and `filter`.
async fn total(browser: &mut Browser, scope: &str, filter: impl AsRef<str>) -> i64 {
    let url = format!("/api/copies?limit=1&{scope}&{}", filter.as_ref());
    ok(browser.get(&url).await)["total"].as_i64().unwrap()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_summary_agrees_with_the_list(pool: PgPool) {
    seed(&pool).await;
    let (_, mut browser) = signed_in(&pool, "kim").await;
    let collections: Vec<i64> = sqlx::query_scalar("SELECT id FROM collections ORDER BY id")
        .fetch_all(&pool)
        .await
        .unwrap();

    // The Location with the most Copies in those under it.
    let (room, under): (i64, i64) = sqlx::query_as(
        "SELECT l.id, count(*) FROM locations l JOIN locations s ON s.parent_id = l.id
         JOIN copies c ON c.location_id = s.id
         GROUP BY l.id ORDER BY count(*) DESC, l.id LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let directly: i64 = sqlx::query_scalar("SELECT count(*) FROM copies WHERE location_id = $1")
        .bind(room)
        .fetch_one(&pool)
        .await
        .unwrap();
    let there = ok(browser
        .get(&format!("/api/copies/summary?location_id={room}"))
        .await);
    assert!(there["total"].as_i64().unwrap() >= directly + under);
    assert_eq!(there["without_location"], 0);

    let scopes = [
        String::new(),
        format!("collection_id={}", collections[0]),
        format!(
            "collection_id={}&collection_id={}",
            collections[1], collections[2]
        ),
        format!("location_id={room}"),
        format!("location_id={room}&collection_id={}", collections[0]),
    ];
    for scope in scopes {
        let summary = ok(browser.get(&format!("/api/copies/summary?{scope}")).await);
        assert_eq!(
            summary["total"].as_i64().unwrap(),
            total(&mut browser, &scope, "").await,
            "{scope}"
        );
        assert_eq!(
            summary["without_location"].as_i64().unwrap(),
            total(&mut browser, &scope, "has_location=false").await,
            "{scope}"
        );
        assert_eq!(
            summary["not_graded"].as_i64().unwrap(),
            total(&mut browser, &scope, "media_graded=false").await,
            "{scope}"
        );

        let genres = summary["genres"].as_array().unwrap();
        assert!(genres.len() > 1, "{summary}");
        let counts: Vec<i64> = genres
            .iter()
            .map(|g| g["count"].as_i64().unwrap())
            .collect();
        assert!(counts.windows(2).all(|w| w[0] >= w[1]), "{counts:?}");
        for genre in genres {
            let name = genre["genre"].as_str().unwrap();
            assert_eq!(
                genre["count"].as_i64().unwrap(),
                total(
                    &mut browser,
                    &scope,
                    format!("genre={}", name.replace(' ', "%20"))
                )
                .await,
                "{scope} {name}"
            );
        }

        let (min, max) = (
            summary["year_min"].as_i64().unwrap(),
            summary["year_max"].as_i64().unwrap(),
        );
        assert!(min <= max);
        let dated = total(
            &mut browser,
            &scope,
            format!("year_min={min}&year_max={max}"),
        )
        .await;
        assert!(dated > 0);
        assert_eq!(
            total(&mut browser, &scope, format!("year_max={}", min - 1)).await,
            0
        );
        assert_eq!(
            total(&mut browser, &scope, format!("year_min={}", max + 1)).await,
            0
        );
    }

    // A Collection nobody has holds nothing, as in the list.
    let summary = ok(browser
        .get("/api/copies/summary?collection_id=999999")
        .await);
    assert_eq!(summary["total"], 0);
    assert_eq!(summary["genres"], json!([]));
    assert_eq!(summary["year_min"], Value::Null);

    let too_many = (0..=100)
        .map(|i| format!("collection_id={i}"))
        .collect::<Vec<_>>()
        .join("&");
    let response = browser
        .get(&format!("/api/copies/summary?{too_many}"))
        .await;
    assert_bad_request(&response, "collection_id");
    let response = browser
        .get(&format!(
            "/api/copies/summary?{}",
            too_many.replace("collection_id", "location_id")
        ))
        .await;
    assert_bad_request(&response, "location_id");

    // A Location that isn't there holds nothing either.
    let summary = ok(browser.get("/api/copies/summary?location_id=999999").await);
    assert_eq!(summary["total"], 0);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_release_list_counts_copies_in_its_scope(pool: PgPool) {
    seed(&pool).await;
    let (_, mut browser) = signed_in(&pool, "kim").await;
    let collection: i64 = sqlx::query_scalar("SELECT id FROM collections WHERE name = $1")
        .bind("Seed vinyl")
        .fetch_one(&pool)
        .await
        .unwrap();
    let total = |page: &Value| page["total"].as_i64().unwrap();

    // The summary agrees with the list's own filters, and with the Copies'
    // summary, everywhere and in one Collection (#263).
    for scope in [String::new(), format!("collection_id={collection}")] {
        let summary = ok(browser.get(&format!("/api/releases/summary?{scope}")).await);
        let list = ok(browser.get(&format!("/api/releases?limit=1&{scope}")).await);
        assert_eq!(summary["releases"], list["total"], "{scope}");
        let copies = ok(browser.get(&format!("/api/copies/summary?{scope}")).await);
        assert_eq!(summary["copies"], copies["total"], "{scope}");
        for (key, filter) in [
            ("without_musicbrainz", "has_musicbrainz=false"),
            ("without_ripped_copy", "has_ripped_copy=false"),
        ] {
            let filtered = ok(browser
                .get(&format!("/api/releases?limit=1&{filter}&{scope}"))
                .await);
            assert_eq!(summary[key], filtered["total"], "{key} {scope}");
            assert!(total(&filtered) > 0, "{key} {scope}: the seed has some");
        }
        // The genres and years the Release list's filters offer, counted
        // as those filters count them.
        let genres = summary["genres"].as_array().unwrap();
        assert!(genres.len() > 3, "{scope}: the seed has genres");
        for genre in &genres[..3] {
            let name = genre["genre"].as_str().unwrap();
            let filtered = ok(browser
                .get(&format!(
                    "/api/releases?limit=1&genre={}&{scope}",
                    urlencode(name)
                ))
                .await);
            assert_eq!(genre["count"], filtered["total"], "{name} {scope}");
        }
        let (min, max) = (
            summary["year_min"].as_i64().unwrap(),
            summary["year_max"].as_i64().unwrap(),
        );
        for (filter, some) in [
            (format!("year_max={}", min - 1), false),
            (format!("year_min={min}&year_max={min}"), true),
            (format!("year_min={max}&year_max={max}"), true),
            (format!("year_min={}", max + 1), false),
        ] {
            let filtered = ok(browser
                .get(&format!("/api/releases?limit=1&{filter}&{scope}"))
                .await);
            assert_eq!(total(&filtered) > 0, some, "{filter} {scope}");
        }
        let ripped = ok(browser
            .get(&format!(
                "/api/releases?limit=1&has_ripped_copy=true&{scope}"
            ))
            .await);
        assert_eq!(
            total(&ripped) + summary["without_ripped_copy"].as_i64().unwrap(),
            summary["releases"].as_i64().unwrap(),
            "{scope}"
        );
    }

    // Each page has one entry of Copies per Release, adding up to the
    // Collection's Copies.
    let mut counted = 0;
    let mut offset = 0;
    loop {
        let page = ok(browser
            .get(&format!(
                "/api/releases?collection_id={collection}&limit=200&offset={offset}"
            ))
            .await);
        let releases = page["releases"].as_array().unwrap();
        let copies = page["copies"].as_array().unwrap();
        assert_eq!(releases.len(), copies.len());
        for entry in copies {
            let count = entry["count"].as_i64().unwrap();
            assert!(count >= 1, "every Release here has a Copy here");
            assert!(entry["rip_state"].is_string());
            counted += count;
        }
        if releases.len() < 200 {
            break;
        }
        offset += 200;
    }
    let summary = ok(browser
        .get(&format!("/api/releases/summary?collection_id={collection}"))
        .await);
    assert_eq!(summary["copies"], counted);

    // A Release without a Copy has none to count, and no rip state.
    let (_, mut other) = signed_in(&pool, "sam").await;
    let someone = artist(&mut other, json!({"original": "Nobody's"}), "Nobody's").await;
    let lonely = release(
        &mut other,
        json!({"original": "Lonely"}),
        &[someone],
        json!({}),
    )
    .await;
    let page = ok(browser
        .get(&format!("/api/releases?artist_id={someone}"))
        .await);
    assert_eq!(page["releases"][0]["id"], lonely);
    assert_eq!(page["copies"], json!([{"count": 0, "rip_state": null}]));
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_artist_list_filters_and_counts_by_collection(pool: PgPool) {
    let (_, mut kim) = signed_in(&pool, "kim").await;
    let ana = artist(&mut kim, json!({"original": "Ana"}), "Ana").await;
    let ben = artist(&mut kim, json!({"original": "Ben"}), "Ben").await;
    let cleo = artist(&mut kim, json!({"original": "Cleo"}), "Cleo").await;
    let tracks = |credited: i64| {
        json!({"media": [{"position": 1, "tracks": [
            {"position": 1, "title": {"original": "Opening"}},
            {"position": 2, "title": {"original": "Guest"},
             "artist_credit": {"entries": [{"artist_id": credited}]}},
        ]}]})
    };
    let own = release(&mut kim, json!({"original": "Own"}), &[ana], tracks(ana)).await;
    let elsewhere = release(
        &mut kim,
        json!({"original": "Elsewhere"}),
        &[ana],
        json!({}),
    )
    .await;
    // Ben appears on Cleo's compilation, credited on a Track only; a Track
    // credit on Ana's own Release isn't appearing on it.
    let sampler = release(
        &mut kim,
        json!({"original": "Sampler"}),
        &[cleo],
        tracks(ben),
    )
    .await;
    let collection = |name: &str| json!({"name": name});
    let mine = id(&created(kim.post("/api/collections", Some(collection("Mine"))).await).await);
    let other = id(&created(
        kim.post("/api/collections", Some(collection("Other")))
            .await,
    )
    .await);
    let mut copies = Vec::new();
    for (release, collection) in [
        (own, mine),
        (own, mine),
        (elsewhere, other),
        (sampler, mine),
    ] {
        let copy = created(
            kim.post(
                "/api/copies",
                Some(json!({"release_id": release, "collection_id": collection})),
            )
            .await,
        )
        .await;
        copies.push(copy);
    }
    // One Copy of Own is ripped Secure, Disc by Disc.
    for disc in copies[0]["discs"].as_array().unwrap() {
        sqlx::query(
            "INSERT INTO rips (disc_id, medium_id, drive_vendor, drive_model, read_offset, \
             verdict, verification, log)
             SELECT id, medium_id, 'SMOKE', 'W', 6, 'secure', '{}', '' FROM discs WHERE id = $1",
        )
        .bind(disc["id"].as_i64().unwrap())
        .execute(&pool)
        .await
        .unwrap();
    }
    let names = |page: &Value| -> Vec<String> {
        page["artists"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["name"]["original"].as_str().unwrap().to_owned())
            .collect()
    };
    let counts = |releases: i64, appears_on: i64, copies: i64, ripped: i64| json!({"releases": releases, "appears_on": appears_on, "copies": copies, "ripped": ripped});

    // Without the new parameters, every Artist, as the pickers want; each
    // with its counts everywhere.
    let all = ok(kim.get("/api/artists").await);
    assert_eq!(names(&all), ["Ana", "Ben", "Cleo"]);
    assert_eq!(all["counts"][0], counts(2, 0, 3, 1));
    assert_eq!(all["counts"][1], counts(0, 1, 0, 0));

    // In one Collection: those its Releases credit, Releases' own credits
    // by default, and counts there (#263).
    let page = ok(kim.get(&format!("/api/artists?collection_id={mine}")).await);
    assert_eq!(names(&page), ["Ana", "Cleo"]);
    assert_eq!(
        page["counts"],
        json!([counts(1, 0, 2, 1), counts(1, 0, 1, 0)])
    );
    let page = ok(kim
        .get(&format!("/api/artists?collection_id={mine}&credited=any"))
        .await);
    assert_eq!(names(&page), ["Ana", "Ben", "Cleo"]);
    let page = ok(kim
        .get(&format!("/api/artists?collection_id={other}"))
        .await);
    assert_eq!(names(&page), ["Ana"]);
    assert_eq!(page["counts"], json!([counts(1, 0, 1, 0)]));

    // Searched, and filtered on MusicBrainz, the same way.
    let page = ok(kim
        .get(&format!(
            "/api/artists?collection_id={mine}&credited=any&q=be"
        ))
        .await);
    assert_eq!(names(&page), ["Ben"]);
    let page = ok(kim
        .get("/api/artists?credited=release&has_musicbrainz=true")
        .await);
    assert_eq!(page["total"], 0);

    // The summary counts what the list has.
    let summary = ok(kim
        .get(&format!("/api/artists/summary?collection_id={mine}"))
        .await);
    assert_eq!(
        summary,
        json!({"artists": 2, "without_musicbrainz": 2, "suggested_links": 0})
    );
    let summary = ok(kim.get("/api/artists/summary?credited=any").await);
    assert_eq!(
        summary,
        json!({"artists": 3, "without_musicbrainz": 3, "suggested_links": 0})
    );

    // Artists nothing credits (#397): none of the above, in any scope, and
    // the summary counts them.
    let dora = artist(&mut kim, json!({"original": "Dora"}), "Dora").await;
    for scope in [String::new(), format!("&collection_id={mine}")] {
        let page = ok(kim.get(&format!("/api/artists?credited=none{scope}")).await);
        assert_eq!(names(&page), ["Dora"], "{scope}");
        assert_eq!(page["counts"], json!([counts(0, 0, 0, 0)]));
    }
    let page = ok(kim.get("/api/artists?credited=none&q=dor").await);
    assert_eq!(page["artists"][0]["id"], dora);
    let summary = ok(kim.get("/api/artists/summary?credited=none").await);
    assert_eq!(
        summary,
        json!({"artists": 1, "without_musicbrainz": 1, "suggested_links": 0})
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_artist_list_sorts_by_name_sort_name_and_releases(pool: PgPool) {
    let (_, mut kim) = signed_in(&pool, "kim").await;
    // Names and sort names in different orders, and a Variant.
    let beatles = artist(&mut kim, json!({"original": "The Beatles"}), "Beatles, The").await;
    let abba = artist(&mut kim, json!({"original": "ABBA"}), "ABBA").await;
    let mina = artist(
        &mut kim,
        json!({"original": "黒沢美奈", "variants": [{"tag": "ja-Latn", "value": "Kurosawa Mina"}]}),
        "Yoake, Mina",
    )
    .await;
    for (title, credited) in [
        ("Help!", beatles),
        ("Abbey Road", beatles),
        ("Waterloo", abba),
        ("Arrival", abba),
        ("Ring", abba),
        ("Yoake", mina),
    ] {
        release(&mut kim, json!({"original": title}), &[credited], json!({})).await;
    }
    let names = |page: &Value| -> Vec<String> {
        page["artists"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["name"]["original"].as_str().unwrap().to_owned())
            .collect()
    };
    let by_sort_name = ["ABBA", "The Beatles", "黒沢美奈"];
    for query in [
        "",
        "?sort=sort_name",
        "?sort=relevance",
        "?credited=release&sort=sort_name",
    ] {
        let page = ok(kim.get(&format!("/api/artists{query}")).await);
        assert_eq!(names(&page), by_sort_name, "{query}");
    }
    let page = ok(kim.get("/api/artists?sort=sort_name&order=desc").await);
    assert_eq!(names(&page), ["黒沢美奈", "The Beatles", "ABBA"]);

    // By name as the User sees it: the romaji, for a User who prefers it.
    let preferred = kim
        .patch(
            "/api/me/preferences",
            json!({"display_variants": ["ja-Latn"]}),
        )
        .await;
    assert_eq!(preferred.status, StatusCode::OK);
    let page = ok(kim.get("/api/artists?sort=name").await);
    assert_eq!(names(&page), ["ABBA", "黒沢美奈", "The Beatles"]);
    let page = ok(kim
        .get("/api/artists?sort=name&order=desc&credited=release")
        .await);
    assert_eq!(names(&page), ["The Beatles", "黒沢美奈", "ABBA"]);

    // By Releases, most first or fewest first; equal counts by sort name.
    let page = ok(kim.get("/api/artists?sort=releases&order=desc").await);
    assert_eq!(names(&page), ["ABBA", "The Beatles", "黒沢美奈"]);
    let page = ok(kim.get("/api/artists?sort=releases").await);
    assert_eq!(names(&page), ["黒沢美奈", "The Beatles", "ABBA"]);
    assert_eq!(page["counts"][0]["releases"], 1);

    let response = kim.get("/api/artists?sort=popularity").await;
    assert_bad_request(&response, "sort");
}

/// A Releases list holds one connection, never a second from the pool
/// while it has one (#933): with every connection held by a list waiting
/// for another, the pool ran dry until it timed out, and every other request
/// failed with it.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_releases_list_needs_one_connection_at_a_time(pool: PgPool) {
    seed(&pool).await;
    let one = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(std::time::Duration::from_secs(2))
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    let (_, mut browser) = signed_in(&one, "kim").await;
    let page = ok(browser.get("/api/releases?limit=5").await);
    assert!(!items(&page, "releases").is_empty(), "{page}");
    let page = ok(browser.get("/api/artists?limit=5").await);
    assert!(!items(&page, "artists").is_empty(), "{page}");
}
