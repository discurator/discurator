//! Exporting the catalogue: `GET /api/export/json` and `GET /api/export/csv`.

use crate::support;

use std::{collections::HashMap, sync::Arc};

use axum::http::{StatusCode, header};
use discurator_server::{
    AppState,
    auth::{self, Auth, Identity, session},
    router,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{Browser, RawResponse, Response};

async fn signed_in(pool: &PgPool) -> Browser {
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
    let mut browser = Browser::new(router(AppState {
        db: pool.clone(),
        auth: Arc::new(Auth::default()),
        events: Default::default(),
        connections: Default::default(),
        drive_offsets: Default::default(),
        musicbrainz: support::no_musicbrainz(),
        discogs: support::no_discogs(),
        secret_key: None,
        images: Default::default(),
        transfer_spool: Default::default(),
        cover_art_archive: support::no_cover_art_archive(),
        apple_music: support::no_apple_music(),
        following: Default::default(),
    }));
    browser.cookies.insert(session::COOKIE.to_owned(), token);
    browser
}

fn id(value: &Value) -> i64 {
    value["id"].as_i64().unwrap()
}

fn created(response: Response) -> Value {
    assert_eq!(response.status, StatusCode::CREATED, "{:?}", response.body);
    response.body
}

const NOTES: &str = "Notes, with a comma, \"quotes\"\nand a second line.";

/// What the tests export: two Collections, a Location inside another, a
/// two-disc Release with a Copy in each Collection, and a Release with no
/// Copies.
struct Catalogue {
    shelves: i64,
    spare: i64,
    release: i64,
    media: [i64; 2],
    lonely: i64,
    shelved: i64,
    spare_copy: i64,
}

async fn catalogue(browser: &mut Browser) -> Catalogue {
    let band = created(
        browser
            .post(
                "/api/artists",
                Some(json!({
                    "name": {"original": "架空バンド", "variants": [{"tag": "ja-Latn", "value": "Kakuu Bando"}]},
                    "sort_name": "Kakuu Bando",
                })),
            )
            .await,
    );
    let guest = created(
        browser
            .post(
                "/api/artists",
                Some(json!({"name": {"original": "Example Guest"}})),
            )
            .await,
    );
    let release = created(
        browser
            .post(
                "/api/releases",
                Some(json!({
                    "title": {"original": "空想", "variants": [
                        {"tag": "en", "value": "Fancy"},
                        {"tag": "ja-Latn", "value": "Kūsō"},
                    ]},
                    "artist_credit": {"entries": [
                        {"artist_id": id(&band), "join_phrase": " feat. "},
                        {"artist_id": id(&guest)},
                    ]},
                    "date": "2001-02",
                    "label": "Example Records",
                    "catalogue_number": "EXR-0001",
                    "barcode": "4900000000001",
                    "country": "jp",
                    "genre": "Pop",
                    "notes": NOTES,
                    "media": [
                        {"position": 1, "disc_ids": ["exampleDiscIdAAAAAAAAAAAAAA-"], "tracks": [
                            {"position": 1, "number": "1", "title": {"original": "一", "variants": [{"tag": "ja-Latn", "value": "Ichi"}]}, "length_ms": 200000},
                            {"position": 2, "number": "2", "title": {"original": "二"}, "artist_credit": {"entries": [{"artist_id": id(&guest)}]}},
                        ]},
                        {"position": 2, "title": {"original": "特典盤", "variants": [{"tag": "ja-Latn", "value": "Tokuten-ban"}]}, "tracks": [
                            {"position": 1, "number": "1", "title": {"original": "三"}},
                        ]},
                    ],
                })),
            )
            .await,
    );
    let lonely = created(
        browser
            .post(
                "/api/releases",
                Some(json!({
                    "title": {"original": "No Copies"},
                    "artist_credit": {"entries": [{"artist_id": id(&guest)}]},
                })),
            )
            .await,
    );
    let shelves = created(
        browser
            .post("/api/collections", Some(json!({"name": "Shelves"})))
            .await,
    );
    let spare = created(
        browser
            .post("/api/collections", Some(json!({"name": "Spare"})))
            .await,
    );
    let room = created(
        browser
            .post("/api/locations", Some(json!({"name": "Room"})))
            .await,
    );
    let box_ = created(
        browser
            .post(
                "/api/locations",
                Some(json!({"name": "Box", "parent_id": id(&room)})),
            )
            .await,
    );
    let media = [id(&release["media"][0]), id(&release["media"][1])];
    let shelved = created(
        browser
            .post(
                "/api/copies",
                Some(json!({
                    "collection_id": id(&shelves),
                    "release_id": id(&release),
                    "location_id": id(&box_),
                    "sleeve_condition": "VG+",
                    "sleeve_type": "Jewel case",
                    "notes": "Obi kept.",
                    "discs": [
                        {"medium_id": media[0], "media_condition": "NM"},
                        {"medium_id": media[1], "media_condition": "VG"},
                    ],
                })),
            )
            .await,
    );
    let spare_copy = created(
        browser
            .post(
                "/api/copies",
                Some(json!({"collection_id": id(&spare), "release_id": id(&release)})),
            )
            .await,
    );
    Catalogue {
        shelves: id(&shelves),
        spare: id(&spare),
        release: id(&release),
        media,
        lonely: id(&lonely),
        shelved: id(&shelved),
        spare_copy: id(&spare_copy),
    }
}

async fn download(browser: &mut Browser, uri: &str) -> RawResponse {
    let response = browser.get_raw(uri, &[]).await;
    assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
    let disposition = response.headers[header::CONTENT_DISPOSITION]
        .to_str()
        .unwrap();
    assert!(
        disposition.starts_with("attachment; filename=\"discurator-"),
        "{disposition}"
    );
    response
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_json_export_has_what_the_api_shows(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    let catalogue = catalogue(&mut browser).await;

    let response = download(&mut browser, "/api/export/json").await;
    assert!(
        response.headers[header::CONTENT_DISPOSITION]
            .to_str()
            .unwrap()
            .ends_with(".json\"")
    );
    let export = response.json();
    assert_eq!(export["version"], discurator_server::VERSION);
    let collections: Vec<&str> = export["collections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|collection| collection["name"].as_str().unwrap())
        .collect();
    assert_eq!(collections, ["Shelves", "Spare"]);
    let paths: Vec<&Value> = export["locations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|location| &location["path"])
        .collect();
    assert_eq!(paths, [&json!(["Room"]), &json!(["Room", "Box"])]);

    // Every Release, by id, the one without Copies too.
    let releases = export["releases"].as_array().unwrap();
    let ids: Vec<i64> = releases.iter().map(id).collect();
    assert_eq!(ids, [catalogue.release, catalogue.lonely]);
    assert_eq!(releases[1]["copies"], json!([]));

    // Each Release is what GET /api/releases/{id} says, and each Copy what
    // GET /api/copies/{id} says, without its Release or its Discogs pushes.
    let mut release = releases[0].clone();
    let copies = release.as_object_mut().unwrap().remove("copies").unwrap();
    let shown = browser
        .get(&format!("/api/releases/{}", catalogue.release))
        .await;
    assert_eq!(release, shown.body);
    assert_eq!(
        release["media"][1]["title"]["variants"][0]["value"],
        "Tokuten-ban"
    );
    assert_eq!(release["notes"], NOTES);
    let copies = copies.as_array().unwrap();
    assert_eq!(copies.len(), 2);
    for (exported, copy_id) in copies.iter().zip([catalogue.shelved, catalogue.spare_copy]) {
        let mut shown = browser.get(&format!("/api/copies/{copy_id}")).await.body;
        let shown_copy = shown.as_object_mut().unwrap();
        shown_copy.remove("release");
        shown_copy.remove("discogs_pushes");
        // The export names the photos; the API counts them (#85).
        assert_eq!(shown_copy.remove("photo_count"), Some(json!(0)));
        // Derived from its Release's Packaging, a suggestion (#866).
        assert_eq!(
            shown_copy.remove("suggested_sleeve_type"),
            Some(Value::Null)
        );
        // Derived from the folder mappings, which aren't exported (#88).
        assert_eq!(
            shown_copy.remove("discogs_folder_location"),
            Some(Value::Null)
        );
        let mut exported = exported.clone();
        assert_eq!(
            exported.as_object_mut().unwrap().remove("photos"),
            Some(json!([]))
        );
        assert_eq!(exported, shown);
    }
    assert_eq!(copies[0]["discs"][1]["media_condition"], "VG");
    assert_eq!(copies[0]["discs"][1]["medium_id"], catalogue.media[1]);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_export_can_be_of_some_collections(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    let catalogue = catalogue(&mut browser).await;

    let uri = format!("/api/export/json?collection_id={}", catalogue.spare);
    let export = download(&mut browser, &uri).await.json();
    assert_eq!(export["collections"].as_array().unwrap().len(), 1);
    assert_eq!(export["collections"][0]["id"], catalogue.spare);
    // Only the Releases with a Copy there, and only those Copies.
    let releases = export["releases"].as_array().unwrap();
    assert_eq!(releases.len(), 1);
    assert_eq!(id(&releases[0]), catalogue.release);
    let copies: Vec<i64> = releases[0]["copies"]
        .as_array()
        .unwrap()
        .iter()
        .map(id)
        .collect();
    assert_eq!(copies, [catalogue.spare_copy]);

    let uri = format!(
        "/api/export/json?collection_id={}&collection_id={}",
        catalogue.spare, catalogue.shelves
    );
    let export = download(&mut browser, &uri).await.json();
    assert_eq!(export["releases"][0]["copies"].as_array().unwrap().len(), 2);

    // A Collection that doesn't exist holds nothing.
    let export = download(&mut browser, "/api/export/json?collection_id=999999")
        .await
        .json();
    assert_eq!(export["collections"], json!([]));
    assert_eq!(export["releases"], json!([]));
    let csv = download(&mut browser, "/api/export/csv?collection_id=999999").await;
    assert_eq!(parse_csv(&csv.body).len(), 1, "only the header");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_csv_export_has_a_row_per_disc(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    let catalogue = catalogue(&mut browser).await;
    // 1.6's fields (#871): a second Labels entry of a number alone, a second
    // genre, Packaging, an obi the shelved Copy hasn't got, and the rest.
    for sql in [
        "INSERT INTO release_labels (release_id, position, label, catalogue_number) \
         VALUES ($1, 2, NULL, 'EXR-0002')",
        "UPDATE releases SET genres = '{Pop,City Pop}', packaging = 'digipak', \
         comes_with = '{obi}', status = 'official', original_date = '1999-03', \
         release_type = 'album' WHERE id = $1",
    ] {
        sqlx::query(sql)
            .bind(catalogue.release)
            .execute(&pool)
            .await
            .unwrap();
    }
    sqlx::query("UPDATE copies SET missing_parts = '{obi}' WHERE id = $1")
        .bind(catalogue.shelved)
        .execute(&pool)
        .await
        .unwrap();

    let response = download(&mut browser, "/api/export/csv").await;
    assert_eq!(
        response.headers[header::CONTENT_TYPE],
        "text/csv; charset=utf-8"
    );
    let lines = parse_csv(&response.body);
    let header = &lines[0];
    let rows: Vec<HashMap<&str, &str>> = lines[1..]
        .iter()
        .map(|line| {
            assert_eq!(line.len(), header.len());
            header
                .iter()
                .map(String::as_str)
                .zip(line.iter().map(String::as_str))
                .collect()
        })
        .collect();
    // Two Copies of two Discs each; the Release without Copies has none.
    assert_eq!(rows.len(), 4);
    let discs: Vec<(String, &str)> = rows
        .iter()
        .map(|row| (row["copy_id"].to_owned(), row["disc_number"]))
        .collect();
    let (shelved, spare) = (
        catalogue.shelved.to_string(),
        catalogue.spare_copy.to_string(),
    );
    assert_eq!(
        discs,
        [
            (shelved.clone(), "1"),
            (shelved.clone(), "2"),
            (spare.clone(), "1"),
            (spare, "2")
        ]
    );

    let first = &rows[0];
    let expected = [
        ("release_id", catalogue.release.to_string()),
        ("title", "空想".to_owned()),
        ("title_display", "空想".to_owned()),
        ("title [en]", "Fancy".to_owned()),
        ("title [ja-Latn]", "Kūsō".to_owned()),
        ("artist", "架空バンド feat. Example Guest".to_owned()),
        (
            "artist_display",
            "架空バンド feat. Example Guest".to_owned(),
        ),
        // The guest has no en Variant, but the band neither: empty.
        ("artist [en]", String::new()),
        (
            "artist [ja-Latn]",
            "Kakuu Bando feat. Example Guest".to_owned(),
        ),
        ("artist_sort", "Kakuu Bando; Example Guest".to_owned()),
        ("date", "2001-02".to_owned()),
        ("year", "2001".to_owned()),
        ("label", "Example Records".to_owned()),
        ("catalogue_number", "EXR-0001".to_owned()),
        ("barcode", "4900000000001".to_owned()),
        ("country", "JP".to_owned()),
        ("genre", "Pop".to_owned()),
        ("musicbrainz_id", String::new()),
        ("release_notes", NOTES.to_owned()),
        ("collection_id", catalogue.shelves.to_string()),
        ("collection", "Shelves".to_owned()),
        ("location", "Room › Box".to_owned()),
        ("sleeve_type", "Jewel case".to_owned()),
        ("sleeve_condition", "VG+".to_owned()),
        ("copy_media_condition", "VG".to_owned()),
        ("copy_rip_state", "not_ripped".to_owned()),
        ("copy_notes", "Obi kept.".to_owned()),
        ("disc_count", "2".to_owned()),
        ("medium_disc_ids", "exampleDiscIdAAAAAAAAAAAAAA-".to_owned()),
        ("track_count", "2".to_owned()),
        ("disc_media_condition", "NM".to_owned()),
        ("disc_rip_state", "not_ripped".to_owned()),
        ("labels", "Example Records: EXR-0001; : EXR-0002".to_owned()),
        ("genres", "Pop; City Pop".to_owned()),
        ("packaging", "digipak".to_owned()),
        ("comes_with", "obi".to_owned()),
        ("status", "official".to_owned()),
        ("original_date", "1999-03".to_owned()),
        ("release_type", "album".to_owned()),
        ("missing_parts", "obi".to_owned()),
    ];
    for (column, value) in expected {
        assert_eq!(first[column], value, "{column}");
    }
    assert_eq!(rows[1]["medium_title"], "特典盤");
    assert_eq!(rows[1]["disc_media_condition"], "VG");
    // The spare Copy has no Location and isn't graded.
    assert_eq!(rows[2]["location"], "");
    assert_eq!(rows[2]["copy_media_condition"], "");
    assert_eq!(rows[2]["collection"], "Spare");
    assert_eq!(rows[2]["missing_parts"], "");
    // The new columns come after every old one, which keep their places.
    assert_eq!(
        header[header.len() - 8..],
        [
            "labels",
            "genres",
            "packaging",
            "comes_with",
            "status",
            "original_date",
            "release_type",
            "missing_parts"
        ]
    );
    assert_eq!(header[header.len() - 9], "disc_rip_state");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn exports_take_at_most_a_hundred_collections(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    let query: Vec<String> = (1..=101).map(|id| format!("collection_id={id}")).collect();
    for format in ["json", "csv"] {
        let response = browser
            .get(&format!("/api/export/{format}?{}", query.join("&")))
            .await;
        assert_eq!(response.status, StatusCode::BAD_REQUEST, "{format}");
        assert_eq!(response.body["code"], "bad_request");
    }
}

/// A CSV document as RFC 4180 has it: quoted fields may hold commas, quotes
/// (doubled) and line breaks; lines end with CRLF.
fn parse_csv(body: &[u8]) -> Vec<Vec<String>> {
    let text = std::str::from_utf8(body).unwrap();
    assert!(text.ends_with("\r\n"), "lines end with CRLF");
    let mut lines = Vec::new();
    let mut line = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match (quoted, c) {
            (true, '"') if chars.peek() == Some(&'"') => {
                chars.next();
                field.push('"');
            }
            (true, '"') => quoted = false,
            (true, c) => field.push(c),
            (false, '"') => quoted = true,
            (false, ',') => line.push(std::mem::take(&mut field)),
            (false, '\r') => {
                assert_eq!(chars.next(), Some('\n'));
                line.push(std::mem::take(&mut field));
                lines.push(std::mem::take(&mut line));
            }
            (false, c) => field.push(c),
        }
    }
    lines
}
