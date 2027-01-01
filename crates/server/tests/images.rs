//! Release images (`/api/releases/{id}/images`, `/api/images/{sha256}`),
//! uploaded and imported from a fake Cover Art Archive and a fake Discogs
//! (`tests/support/fake_images.rs`, `fake_discogs.rs`).

use crate::support;

use std::{io::Cursor, path::Path, sync::Arc, time::Duration};

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use discurator_server::{
    AppState,
    auth::{self, Auth, Identity, session},
    images::{
        self, ImageKind, ImageSource, NewImage,
        cover_art_archive::{self, CoverArtArchive},
        store::{self, Store},
    },
    router,
    secret_key::SecretKey,
};
use image::{DynamicImage, ImageFormat, RgbImage, RgbaImage};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{
    Browser, EventStream, Part, Response,
    fake_discogs::{FakeDiscogs, TOKEN},
    fake_images::{FakeCoverArtArchive, FakeImageHost, jpeg},
};

/// The Japanese CD of The Wall the Cover Art Archive has fifteen images of.
const THE_WALL_MBID: &str = "c217d68b-7c08-3a14-a6f9-91f9aaeb1c1f";
/// Its chosen front.
const THE_WALL_FRONT: &str = "34513403509";
/// SINGLE COLLECTION VOL.2: one image, a front.
const UTADA_MBID: &str = "1d231286-61e1-45b4-8d83-a83638088cb4";
/// A release the archive has no images of.
const NO_ART_MBID: &str = "8e084f59-9eee-4dd1-9449-462ae7a9747f";
/// The Wall = ザ・ウォール on Discogs: twelve images, the first primary.
const THE_WALL_DISCOGS: i64 = 7789130;

struct Setup {
    browser: Browser,
    state: AppState,
    data: tempdir::Dir,
}

/// Temporary directories, removed when dropped.
mod tempdir {
    use std::path::{Path, PathBuf};

    pub struct Dir(PathBuf);

    impl Dir {
        pub fn new() -> Self {
            let mut name = [0u8; 8];
            getrandom::fill(&mut name).unwrap();
            let name: String = name.iter().map(|b| format!("{b:02x}")).collect();
            let path = std::env::temp_dir().join(format!("discurator-images-{name}"));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        pub fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

async fn session_for(pool: &PgPool) -> String {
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
    session::create(pool, user.id, support::SESSION_LIFETIME)
        .await
        .unwrap()
}

/// A signed-in browser on an app keeping images in a temporary data
/// directory, at most `max_bytes` each, with `change` made to its state.
async fn setup_with(pool: &PgPool, max_bytes: u64, change: impl FnOnce(&mut AppState)) -> Setup {
    let data = tempdir::Dir::new();
    let mut state = support::state(pool.clone());
    state.auth = Arc::new(Auth::default());
    state.images = Store::open(Some(data.path()), max_bytes).unwrap();
    change(&mut state);
    let mut browser = Browser::new(router(state.clone()));
    browser
        .cookies
        .insert(session::COOKIE.to_owned(), session_for(pool).await);
    Setup {
        browser,
        state,
        data,
    }
}

async fn setup(pool: &PgPool) -> Setup {
    setup_with(pool, 32 * 1024 * 1024, |_| {}).await
}

fn assert_status(response: &Response, status: StatusCode) {
    assert_eq!(response.status, status, "{:?}", response.body);
}

fn assert_error(response: &Response, status: StatusCode, code: &str) {
    assert_status(response, status);
    assert_eq!(response.body["code"], code, "{:?}", response.body);
}

/// A Release with `media` Media, linked to `musicbrainz_id` and
/// `discogs_id` if given. Returns its id and its Media's ids.
async fn release(
    browser: &mut Browser,
    media: usize,
    musicbrainz_id: Option<&str>,
    discogs_id: Option<i64>,
) -> (i64, Vec<i64>) {
    let artist = browser
        .post(
            "/api/artists",
            Some(json!({"name": {"original": "Pink Floyd"}})),
        )
        .await;
    let artist_id = match artist.status {
        StatusCode::CREATED => artist.body["id"].as_i64().unwrap(),
        _ => panic!("{:?}", artist.body),
    };
    let media: Vec<Value> = (1..=media)
        .map(|position| {
            json!({"position": position, "tracks": [
                {"position": 1, "title": {"original": format!("Track {position}")}},
            ]})
        })
        .collect();
    let response = browser
        .post(
            "/api/releases",
            Some(json!({
                "title": {"original": "The Wall"},
                "artist_credit": {"entries": [{"artist_id": artist_id}]},
                "musicbrainz_id": musicbrainz_id,
                "discogs_id": discogs_id,
                "media": media,
            })),
        )
        .await;
    assert_status(&response, StatusCode::CREATED);
    let ids = response.body["media"]
        .as_array()
        .unwrap()
        .iter()
        .map(|medium| medium["id"].as_i64().unwrap())
        .collect();
    (response.body["id"].as_i64().unwrap(), ids)
}

fn encode(image: DynamicImage, format: ImageFormat) -> Vec<u8> {
    let mut out = Vec::new();
    image.write_to(&mut Cursor::new(&mut out), format).unwrap();
    out
}

fn png(width: u32, height: u32, shade: u8) -> Vec<u8> {
    encode(
        DynamicImage::ImageRgb8(RgbImage::from_pixel(
            width,
            height,
            image::Rgb([shade, 100, 200]),
        )),
        ImageFormat::Png,
    )
}

/// Upload `bytes` as an image of the Release.
async fn upload(
    browser: &mut Browser,
    release_id: i64,
    bytes: &[u8],
    kind: &str,
    medium_id: Option<i64>,
) -> Response {
    let medium = medium_id.map(|id| id.to_string());
    let mut parts = vec![
        Part::Text("kind", kind),
        Part::File("file", "cover.jpg", "image/jpeg", bytes),
    ];
    if let Some(medium) = &medium {
        parts.push(Part::Text("medium_id", medium));
    }
    browser
        .upload(&format!("/api/releases/{release_id}/images"), &parts)
        .await
}

async fn uploaded(
    browser: &mut Browser,
    release_id: i64,
    bytes: &[u8],
    kind: &str,
    medium_id: Option<i64>,
) -> Value {
    let response = upload(browser, release_id, bytes, kind, medium_id).await;
    assert_status(&response, StatusCode::CREATED);
    response.body
}

async fn images(browser: &mut Browser, release_id: i64) -> Vec<Value> {
    let response = browser
        .get(&format!("/api/releases/{release_id}/images"))
        .await;
    assert_status(&response, StatusCode::OK);
    response.body["images"].as_array().unwrap().clone()
}

/// `(id, kind, medium_id, position)` of each image, in the list's order.
fn layout(images: &[Value]) -> Vec<(i64, String, Option<i64>, i64)> {
    images
        .iter()
        .map(|image| {
            (
                image["id"].as_i64().unwrap(),
                image["kind"].as_str().unwrap().to_owned(),
                image["medium_id"].as_i64(),
                image["position"].as_i64().unwrap(),
            )
        })
        .collect()
}

/// The files under the data directory's `images/`, by name, sorted.
fn files(data: &Path) -> Vec<String> {
    let mut names = Vec::new();
    let Ok(dirs) = std::fs::read_dir(data.join("images")) else {
        return names;
    };
    for dir in dirs {
        let dir = dir.unwrap();
        if dir.file_name() == "tmp" || dir.file_name() == store::QUARANTINE {
            continue;
        }
        for file in std::fs::read_dir(dir.path()).unwrap() {
            names.push(file.unwrap().file_name().into_string().unwrap());
        }
    }
    names.sort();
    names
}

/// The files in quarantine under the data directory's `images/`, by
/// name, sorted, whichever batch they are in.
fn quarantined(data: &Path) -> Vec<String> {
    let mut names = Vec::new();
    let Ok(batches) = std::fs::read_dir(data.join("images").join(store::QUARANTINE)) else {
        return names;
    };
    for batch in batches {
        for file in std::fs::read_dir(batch.unwrap().path()).unwrap() {
            names.push(file.unwrap().file_name().into_string().unwrap());
        }
    }
    names.sort();
    names
}

// --- Uploading ---

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn uploads_that_arent_multipart_get_json_errors(pool: PgPool) {
    let Setup { mut browser, .. } = setup(&pool).await;
    let (id, _) = release(&mut browser, 1, None, None).await;
    let uri = format!("/api/releases/{id}/images");
    // `Browser::send` fails the test on a body that isn't JSON.
    for (content_type, body) in [
        // Not multipart at all.
        (Some("application/json"), r#"{"kind": "front"}"#),
        (None, "kind=front"),
        // Multipart without a boundary, or with an empty one.
        (Some("multipart/form-data"), "--x\r\n"),
        (Some("multipart/form-data; boundary="), "--x\r\n"),
        // A boundary the body doesn't use, and a body cut short.
        (
            Some("multipart/form-data; boundary=elsewhere"),
            "--discurator\r\nContent-Disposition: form-data; name=\"kind\"\r\n\r\nfront\r\n--discurator--\r\n",
        ),
        (
            Some("multipart/form-data; boundary=discurator"),
            "--discurator\r\nContent-Disposition: form-data; name=\"kind\"\r\n\r\nfro",
        ),
    ] {
        let mut request = Request::post(&uri);
        if let Some(content_type) = content_type {
            request = request.header(header::CONTENT_TYPE, content_type);
        }
        let refused = browser.send(request, Body::from(body)).await;
        assert_error(&refused, StatusCode::BAD_REQUEST, "bad_request");
        let message = refused.body["message"].as_str().unwrap();
        assert!(!message.contains("too long"), "{message}");
    }
    assert!(images(&mut browser, id).await.is_empty());
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn uploads_are_told_by_their_bytes(pool: PgPool) {
    let Setup { mut browser, .. } = setup(&pool).await;
    let (id, _) = release(&mut browser, 1, None, None).await;

    // A PNG, sent as cover.jpg and image/jpeg.
    let image = uploaded(&mut browser, id, &png(1000, 500, 1), "back", None).await;
    assert_eq!(image["mime_type"], "image/png");
    assert_eq!(image["kind"], "back");
    assert_eq!(image["source"], "upload");
    assert_eq!(image["source_id"], Value::Null);
    assert_eq!(
        (image["width"].as_i64(), image["height"].as_i64()),
        (Some(1000), Some(500))
    );
    assert_eq!(image["position"], 1);
    let sha256 = image["sha256"].as_str().unwrap();
    assert_eq!(image["url"], format!("/api/images/{sha256}"));
    assert_eq!(
        image["thumbnails"]["small"],
        format!("/api/images/{sha256}/thumbnails/256")
    );

    let webp = encode(
        DynamicImage::ImageRgba8(RgbaImage::from_pixel(30, 20, image::Rgba([1, 2, 3, 128]))),
        ImageFormat::WebP,
    );
    let gif = encode(
        DynamicImage::ImageRgba8(RgbaImage::from_pixel(10, 10, image::Rgba([9, 8, 7, 255]))),
        ImageFormat::Gif,
    );
    for (bytes, mime_type) in [
        (jpeg("a", 40, 30), "image/jpeg"),
        (webp, "image/webp"),
        (gif, "image/gif"),
    ] {
        let image = uploaded(&mut browser, id, &bytes, "booklet", None).await;
        assert_eq!(image["mime_type"], mime_type);
    }
    let positions: Vec<i64> = layout(&images(&mut browser, id).await)
        .iter()
        .map(|image| image.3)
        .collect();
    assert_eq!(positions, [1, 2, 3, 4]);

    // Not an image, or not one kept.
    let svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>";
    let refused = upload(&mut browser, id, svg, "other", None).await;
    assert_error(
        &refused,
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        "unsupported_media_type",
    );
    let mut bmp = b"BM".to_vec();
    bmp.resize(64, 0);
    let refused = upload(&mut browser, id, &bmp, "other", None).await;
    assert_error(
        &refused,
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        "unsupported_media_type",
    );
    // A PNG cut short: it sniffs as one, but doesn't decode.
    let mut cut = png(200, 200, 2);
    cut.truncate(cut.len() / 2);
    let refused = upload(&mut browser, id, &cut, "other", None).await;
    assert_error(&refused, StatusCode::BAD_REQUEST, "bad_request");
    assert!(
        refused.body["message"]
            .as_str()
            .unwrap()
            .contains("doesn't decode")
    );

    // Fields missing or wrong.
    let refused = browser
        .upload(
            &format!("/api/releases/{id}/images"),
            &[Part::Text("kind", "front")],
        )
        .await;
    assert_error(&refused, StatusCode::BAD_REQUEST, "bad_request");
    let refused = upload(&mut browser, id, &png(5, 5, 3), "poster", None).await;
    assert_error(&refused, StatusCode::BAD_REQUEST, "bad_request");
    let refused = upload(&mut browser, 999_999, &png(5, 5, 3), "back", None).await;
    assert_error(&refused, StatusCode::NOT_FOUND, "not_found");
    assert_eq!(images(&mut browser, id).await.len(), 4);
}

/// A PNG of noise, which doesn't compress: about `width` × `height` × 3
/// bytes.
fn noise(width: u32, height: u32) -> Vec<u8> {
    let mut state = 0x2545_f491_u32;
    let image = RgbImage::from_fn(width, height, |_, _| {
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as u8
        };
        image::Rgb([next(), next(), next()])
    });
    encode(DynamicImage::ImageRgb8(image), ImageFormat::Png)
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn uploads_over_the_size_limit_are_refused(pool: PgPool) {
    let Setup {
        mut browser, data, ..
    } = setup_with(&pool, 4_000_000, |_| {}).await;
    let (id, _) = release(&mut browser, 1, None, None).await;

    let big = noise(1300, 1300);
    assert!(big.len() > 4_000_000, "{}", big.len());
    let refused = upload(&mut browser, id, &big, "front", None).await;
    assert_error(&refused, StatusCode::PAYLOAD_TOO_LARGE, "too_large");
    assert!(
        refused.body["message"]
            .as_str()
            .unwrap()
            .contains("4000000")
    );
    assert!(files(data.path()).is_empty());

    // Under the limit, though over axum's default of 2 MB for a body.
    let fits = noise(1000, 1000);
    assert!(
        fits.len() > 2_100_000 && fits.len() < 4_000_000,
        "{}",
        fits.len()
    );
    let image = uploaded(&mut browser, id, &fits, "front", None).await;
    assert_eq!(image["byte_size"].as_u64(), Some(fits.len() as u64));
    assert_eq!(files(data.path()).len(), 3);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn without_a_data_directory_nothing_is_kept(pool: PgPool) {
    let Setup { mut browser, .. } =
        setup_with(&pool, 1_000_000, |state| state.images = Store::default()).await;
    let (id, _) = release(&mut browser, 1, None, None).await;
    let refused = upload(&mut browser, id, &png(5, 5, 1), "front", None).await;
    assert_error(&refused, StatusCode::UNPROCESSABLE_ENTITY, "unprocessable");
    assert!(images(&mut browser, id).await.is_empty());
}

// --- The front ---

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_release_has_one_front(pool: PgPool) {
    let Setup { mut browser, .. } = setup(&pool).await;
    let (id, media) = release(&mut browser, 1, None, None).await;

    let first = uploaded(&mut browser, id, &png(10, 10, 1), "front", None).await;
    let second = uploaded(&mut browser, id, &png(10, 10, 2), "front", None).await;
    let back = uploaded(&mut browser, id, &png(10, 10, 3), "back", None).await;
    let kinds: Vec<(i64, String)> = layout(&images(&mut browser, id).await)
        .into_iter()
        .map(|image| (image.0, image.1))
        .collect();
    assert_eq!(
        kinds,
        [
            (first["id"].as_i64().unwrap(), "other".to_owned()),
            (second["id"].as_i64().unwrap(), "front".to_owned()),
            (back["id"].as_i64().unwrap(), "back".to_owned()),
        ]
    );

    // Making another the front.
    let made = browser
        .patch(
            &format!("/api/releases/{id}/images/{}", back["id"]),
            json!({"kind": "front"}),
        )
        .await;
    assert_status(&made, StatusCode::OK);
    assert_eq!(made.body["kind"], "front");
    let fronts: Vec<i64> = layout(&images(&mut browser, id).await)
        .into_iter()
        .filter(|image| image.1 == "front")
        .map(|image| image.0)
        .collect();
    assert_eq!(fronts, [back["id"].as_i64().unwrap()]);

    // The front is the Release's, never a Medium's.
    let refused = upload(&mut browser, id, &png(10, 10, 4), "front", Some(media[0])).await;
    assert_error(&refused, StatusCode::BAD_REQUEST, "bad_request");
    let refused = browser
        .patch(
            &format!("/api/releases/{id}/images/{}", back["id"]),
            json!({"medium_id": media[0]}),
        )
        .await;
    assert_error(&refused, StatusCode::BAD_REQUEST, "bad_request");

    // The database holds to both, whatever the code does.
    let sha256 = "f".repeat(64);
    sqlx::query(
        "INSERT INTO image_files (sha256, mime_type, width, height, byte_size) \
         VALUES ($1, 'image/png', 1, 1, 1)",
    )
    .bind(&sha256)
    .execute(&pool)
    .await
    .unwrap();
    let second_front = sqlx::query(
        "INSERT INTO release_images (release_id, kind, position, source, sha256) \
         VALUES ($1, 'front', 9, 'upload', $2)",
    )
    .bind(id)
    .bind(sha256)
    .execute(&pool)
    .await
    .unwrap_err();
    assert_eq!(
        second_front.as_database_error().unwrap().constraint(),
        Some("release_images_front")
    );
    let medium_front =
        sqlx::query("UPDATE release_images SET kind = 'front', medium_id = $2 WHERE id = $1")
            .bind(first["id"].as_i64().unwrap())
            .bind(media[0])
            .execute(&pool)
            .await
            .unwrap_err();
    assert_eq!(
        medium_front.as_database_error().unwrap().constraint(),
        Some("release_images_front_of_release")
    );

    // Summaries carry the front, the Release's and its Copies'.
    let front_sha256 = made.body["sha256"].as_str().unwrap();
    let got = browser.get(&format!("/api/releases/{id}")).await;
    assert_eq!(got.body["front_image"]["id"], back["id"]);
    assert_eq!(
        got.body["front_image"]["thumbnails"]["large"],
        format!("/api/images/{front_sha256}/thumbnails/512")
    );
    let list = browser.get("/api/releases").await;
    assert_eq!(
        list.body["releases"][0]["front_image"]["sha256"],
        front_sha256
    );
    assert_eq!(list.body["releases"][0]["front_image"]["width"], 10);
    let collection = browser
        .post("/api/collections", Some(json!({"name": "CDs"})))
        .await;
    let copy = browser
        .post(
            "/api/copies",
            Some(json!({"collection_id": collection.body["id"], "release_id": id})),
        )
        .await;
    assert_status(&copy, StatusCode::CREATED);
    assert_eq!(copy.body["release"]["front_image"]["id"], back["id"]);
    let copies = browser.get("/api/copies").await;
    assert_eq!(
        copies.body["copies"][0]["release"]["front_image"]["id"],
        back["id"]
    );

    // Deleting the front leaves none.
    let deleted = browser
        .delete(&format!("/api/releases/{id}/images/{}", back["id"]))
        .await;
    assert_status(&deleted, StatusCode::NO_CONTENT);
    let got = browser.get(&format!("/api/releases/{id}")).await;
    assert_eq!(got.body["front_image"], Value::Null);
    let list = browser.get("/api/releases").await;
    assert_eq!(list.body["releases"][0]["front_image"], Value::Null);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn changing_the_front_is_published(pool: PgPool) {
    let Setup {
        mut browser, state, ..
    } = setup(&pool).await;
    let (id, _) = release(&mut browser, 1, None, None).await;
    let app = router(state);
    let cookie = format!("{}={}", session::COOKIE, browser.cookies[session::COOKIE]);
    let mut stream = EventStream::open(&app, &cookie, None).await;
    stream.next().await; // The event with only an id.

    let front = uploaded(&mut browser, id, &png(10, 10, 1), "front", None).await;
    let (_, event) = stream.next_event().await;
    assert_eq!(
        event,
        json!({"type": "release_images_changed", "release_id": id})
    );
    let (_, event) = stream.next_event().await;
    assert_eq!(
        event,
        json!({"type": "release_front_changed", "release_id": id, "image_id": front["id"]})
    );

    let back = uploaded(&mut browser, id, &png(10, 10, 2), "back", None).await;
    let (_, event) = stream.next_event().await;
    assert_eq!(event["type"], "release_images_changed");
    assert!(stream.is_quiet().await, "a back isn't a new front");

    browser
        .patch(
            &format!("/api/releases/{id}/images/{}", back["id"]),
            json!({"kind": "front"}),
        )
        .await;
    stream.next_event().await;
    let (_, event) = stream.next_event().await;
    assert_eq!(event["image_id"], back["id"]);

    // A comment isn't the front changing.
    browser
        .patch(
            &format!("/api/releases/{id}/images/{}", back["id"]),
            json!({"comment": "with the obi"}),
        )
        .await;
    stream.next_event().await;
    assert!(stream.is_quiet().await);

    browser
        .delete(&format!("/api/releases/{id}/images/{}", back["id"]))
        .await;
    stream.next_event().await;
    let (_, event) = stream.next_event().await;
    assert_eq!(
        event,
        json!({"type": "release_front_changed", "release_id": id, "image_id": null})
    );
}

// --- Media and order ---

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn media_have_images_of_their_own(pool: PgPool) {
    let Setup { mut browser, .. } = setup(&pool).await;
    let (id, media) = release(&mut browser, 2, None, None).await;
    let (other, other_media) = release(&mut browser, 1, None, None).await;

    let sleeve_2 = uploaded(
        &mut browser,
        id,
        &png(9, 9, 1),
        "sleeve_front",
        Some(media[1]),
    )
    .await;
    let cd_1 = uploaded(&mut browser, id, &png(9, 9, 2), "cd", Some(media[0])).await;
    let back = uploaded(&mut browser, id, &png(9, 9, 3), "back", None).await;
    let cd_2 = uploaded(&mut browser, id, &png(9, 9, 4), "cd", Some(media[1])).await;
    let front = uploaded(&mut browser, id, &png(9, 9, 5), "front", None).await;
    let listed = layout(&images(&mut browser, id).await);
    assert_eq!(
        listed,
        [
            (back["id"].as_i64().unwrap(), "back".into(), None, 1),
            (front["id"].as_i64().unwrap(), "front".into(), None, 2),
            (cd_1["id"].as_i64().unwrap(), "cd".into(), Some(media[0]), 1),
            (
                sleeve_2["id"].as_i64().unwrap(),
                "sleeve_front".into(),
                Some(media[1]),
                1
            ),
            (cd_2["id"].as_i64().unwrap(), "cd".into(), Some(media[1]), 2),
        ]
    );

    // Another Release's Medium isn't one of these.
    let refused = upload(&mut browser, id, &png(9, 9, 6), "cd", Some(other_media[0])).await;
    assert_error(&refused, StatusCode::BAD_REQUEST, "bad_request");
    let refused = browser
        .patch(
            &format!("/api/releases/{other}/images/{}", back["id"]),
            json!({"kind": "obi"}),
        )
        .await;
    assert_error(&refused, StatusCode::NOT_FOUND, "not_found");

    // Moving one to another Medium puts it last there and closes the gap.
    let moved = browser
        .patch(
            &format!("/api/releases/{id}/images/{}", sleeve_2["id"]),
            json!({"medium_id": media[0]}),
        )
        .await;
    assert_status(&moved, StatusCode::OK);
    assert_eq!(
        (
            moved.body["medium_id"].as_i64(),
            moved.body["position"].as_i64()
        ),
        (Some(media[0]), Some(2))
    );
    let listed = layout(&images(&mut browser, id).await);
    assert_eq!(
        listed[4],
        (cd_2["id"].as_i64().unwrap(), "cd".into(), Some(media[1]), 1)
    );

    // A Release that drops a Medium keeps its images, as its own.
    let got = browser.get(&format!("/api/releases/{id}")).await.body;
    let medium = &got["media"][0];
    let body = json!({
        "title": got["title"],
        "artist_credit": {"entries": [{"artist_id": got["artist_credit"]["entries"][0]["artist"]["id"]}]},
        "media": [{
            "id": medium["id"],
            "position": 1,
            "tracks": [{
                "id": medium["tracks"][0]["id"],
                "position": 1,
                "title": medium["tracks"][0]["title"],
            }],
        }],
    });
    let replaced = browser.put(&format!("/api/releases/{id}"), body).await;
    assert_status(&replaced, StatusCode::OK);
    let listed = layout(&images(&mut browser, id).await);
    assert_eq!(
        listed,
        [
            (back["id"].as_i64().unwrap(), "back".into(), None, 1),
            (front["id"].as_i64().unwrap(), "front".into(), None, 2),
            (cd_2["id"].as_i64().unwrap(), "cd".into(), None, 3),
            (cd_1["id"].as_i64().unwrap(), "cd".into(), Some(media[0]), 1),
            (
                sleeve_2["id"].as_i64().unwrap(),
                "sleeve_front".into(),
                Some(media[0]),
                2
            ),
        ]
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn images_are_reordered_within_their_group(pool: PgPool) {
    let Setup { mut browser, .. } = setup(&pool).await;
    let (id, media) = release(&mut browser, 1, None, None).await;
    let mut own = Vec::new();
    for shade in 1..=3 {
        own.push(
            uploaded(&mut browser, id, &png(5, 5, shade), "booklet", None).await["id"]
                .as_i64()
                .unwrap(),
        );
    }
    let mut discs = Vec::new();
    for shade in 4..=5 {
        discs.push(
            uploaded(&mut browser, id, &png(5, 5, shade), "cd", Some(media[0])).await["id"]
                .as_i64()
                .unwrap(),
        );
    }
    let order =
        |medium_id: Option<i64>, ids: &[i64]| json!({"medium_id": medium_id, "image_ids": ids});

    let reordered = browser
        .put(
            &format!("/api/releases/{id}/images/order"),
            order(None, &[own[2], own[0], own[1]]),
        )
        .await;
    assert_status(&reordered, StatusCode::OK);
    let listed: Vec<(i64, i64)> = layout(reordered.body["images"].as_array().unwrap())
        .into_iter()
        .map(|image| (image.0, image.3))
        .collect();
    assert_eq!(
        listed,
        [
            (own[2], 1),
            (own[0], 2),
            (own[1], 3),
            (discs[0], 1),
            (discs[1], 2)
        ]
    );
    let reordered = browser
        .put(
            &format!("/api/releases/{id}/images/order"),
            order(Some(media[0]), &[discs[1], discs[0]]),
        )
        .await;
    assert_status(&reordered, StatusCode::OK);
    assert_eq!(reordered.body["images"][3]["id"], discs[1]);

    // The whole group, each once, and only it.
    for wrong in [
        order(None, &[own[0], own[1]]),
        order(None, &[own[0], own[1], own[1]]),
        order(None, &[own[0], own[1], own[2], discs[0]]),
        order(Some(media[0]), &[discs[0]]),
    ] {
        let refused = browser
            .put(&format!("/api/releases/{id}/images/order"), wrong)
            .await;
        assert_error(&refused, StatusCode::BAD_REQUEST, "bad_request");
    }

    // Deleting one closes the gap.
    browser
        .delete(&format!("/api/releases/{id}/images/{}", own[2]))
        .await;
    let positions: Vec<(i64, i64)> = layout(&images(&mut browser, id).await)
        .into_iter()
        .filter(|image| image.2.is_none())
        .map(|image| (image.0, image.3))
        .collect();
    assert_eq!(positions, [(own[0], 1), (own[1], 2)]);
}

// --- Files ---

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn files_are_kept_once_and_deleted_when_unused(pool: PgPool) {
    let Setup {
        mut browser, data, ..
    } = setup(&pool).await;
    let (a, _) = release(&mut browser, 1, None, None).await;
    let (b, _) = release(&mut browser, 1, None, None).await;
    let bytes = png(600, 600, 7);

    let in_a = uploaded(&mut browser, a, &bytes, "front", None).await;
    let in_b = uploaded(&mut browser, b, &bytes, "back", None).await;
    let sha256 = in_a["sha256"].as_str().unwrap().to_owned();
    assert_eq!(in_b["sha256"], sha256);
    assert_eq!(
        files(data.path()),
        [
            sha256.clone(),
            format!("{sha256}.256.jpg"),
            format!("{sha256}.512.jpg")
        ]
    );
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM image_files")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 1);
    let stored =
        std::fs::read(data.path().join("images").join(&sha256[..2]).join(&sha256)).unwrap();
    assert_eq!(stored, bytes);

    // Once per Release.
    let refused = upload(&mut browser, a, &bytes, "other", None).await;
    assert_error(&refused, StatusCode::CONFLICT, "conflict");

    // Still used by B.
    browser
        .delete(&format!("/api/releases/{a}/images/{}", in_a["id"]))
        .await;
    assert_eq!(files(data.path()).len(), 3);
    let served = browser.get_raw(&format!("/api/images/{sha256}"), &[]).await;
    assert_eq!(served.status, StatusCode::OK);

    // Unused, so gone, row and all.
    browser
        .delete(&format!("/api/releases/{b}/images/{}", in_b["id"]))
        .await;
    assert!(files(data.path()).is_empty());
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM image_files")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 0);
    let served = browser.get_raw(&format!("/api/images/{sha256}"), &[]).await;
    assert_eq!(served.status, StatusCode::NOT_FOUND);

    // Deleting a Release deletes its images, and their files.
    let kept = uploaded(&mut browser, a, &png(20, 20, 1), "front", None).await;
    uploaded(&mut browser, a, &png(20, 20, 2), "back", None).await;
    uploaded(&mut browser, b, &png(20, 20, 2), "back", None).await;
    assert_eq!(files(data.path()).len(), 6);
    let deleted = browser.delete(&format!("/api/releases/{a}")).await;
    assert_status(&deleted, StatusCode::NO_CONTENT);
    let left = files(data.path());
    assert_eq!(left.len(), 3, "{left:?}");
    assert!(
        !left
            .iter()
            .any(|name| name.starts_with(kept["sha256"].as_str().unwrap()))
    );
}

// --- Files left by failed adds ---

/// Make the database refuse spines at the `release_images` insert, which
/// comes after the file is written.
async fn refuse_spines(pool: &PgPool) {
    sqlx::query("ALTER TABLE release_images ADD CONSTRAINT refused CHECK (kind <> 'spine')")
        .execute(pool)
        .await
        .unwrap();
}

fn uploaded_as(kind: ImageKind) -> NewImage {
    NewImage {
        kind,
        medium_id: None,
        comment: None,
        source: ImageSource::Upload,
        source_id: None,
        source_url: None,
    }
}

async fn image_file_rows(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM image_files")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The image's file and thumbnails, by name.
fn kept_as(sha256: &str) -> [String; 3] {
    [
        sha256.to_owned(),
        format!("{sha256}.256.jpg"),
        format!("{sha256}.512.jpg"),
    ]
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_failed_add_leaves_no_file(pool: PgPool) {
    let Setup {
        mut browser, data, ..
    } = setup(&pool).await;
    let (a, _) = release(&mut browser, 1, None, None).await;
    let (b, _) = release(&mut browser, 1, None, None).await;
    refuse_spines(&pool).await;
    let bytes = png(300, 300, 3);

    let refused = upload(&mut browser, a, &bytes, "spine", None).await;
    assert_error(&refused, StatusCode::INTERNAL_SERVER_ERROR, "internal");
    assert!(files(data.path()).is_empty(), "{:?}", files(data.path()));
    assert_eq!(image_file_rows(&pool).await, 0);

    // A file another Release uses stays when an add of it fails.
    let in_b = uploaded(&mut browser, b, &bytes, "back", None).await;
    let refused = upload(&mut browser, a, &bytes, "spine", None).await;
    assert_error(&refused, StatusCode::INTERNAL_SERVER_ERROR, "internal");
    let sha256 = in_b["sha256"].as_str().unwrap();
    assert_eq!(files(data.path()), kept_as(sha256));
    let served = browser.get_raw(&format!("/api/images/{sha256}"), &[]).await;
    assert_eq!(served.status, StatusCode::OK);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_add_given_up_on_leaves_no_file(pool: PgPool) {
    let Setup {
        mut browser,
        state,
        data,
    } = setup(&pool).await;
    let (a, _) = release(&mut browser, 1, None, None).await;
    // Hold every image's insert, after its file is written, so the add can
    // be dropped there, as a request is when its client goes away.
    sqlx::raw_sql(
        "CREATE FUNCTION hold() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN PERFORM pg_sleep(2); RETURN NEW; END $$; \
         CREATE TRIGGER hold BEFORE INSERT ON release_images \
         FOR EACH ROW EXECUTE FUNCTION hold()",
    )
    .execute(&pool)
    .await
    .unwrap();
    let prepared = state.images.prepare(png(300, 300, 4)).await.unwrap();
    let expected = kept_as(&prepared.sha256);

    let back = uploaded_as(ImageKind::Back);
    let add = images::add(&pool, &state.images, a, &back, &prepared);
    let written = async {
        while files(data.path()) != expected {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::select! {
        result = add => panic!("the add finished first: {:?}", result.map(|changed| changed.value)),
        () = written => {}
    }

    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while !files(data.path()).is_empty() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "{:?}",
            files(data.path())
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(image_file_rows(&pool).await, 0);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn adds_of_the_same_bytes_at_once_keep_their_file(pool: PgPool) {
    let Setup {
        mut browser,
        state,
        data,
    } = setup(&pool).await;
    let (a, _) = release(&mut browser, 1, None, None).await;
    let (b, _) = release(&mut browser, 1, None, None).await;
    refuse_spines(&pool).await;
    let store = &state.images;
    let (back, spine, inlay) = (
        uploaded_as(ImageKind::Back),
        uploaded_as(ImageKind::Spine),
        uploaded_as(ImageKind::Inlay),
    );
    let mut kept = Vec::new();

    for round in 0..8u8 {
        // Both succeed: one writes the file, the other finds it.
        let both = store.prepare(png(64, 64, round)).await.unwrap();
        let (in_a, in_b) = tokio::join!(
            images::add(&pool, store, a, &back, &both),
            images::add(&pool, store, b, &back, &both),
        );
        in_a.unwrap();
        in_b.unwrap();
        kept.extend(kept_as(&both.sha256));

        // One fails, and must not take the other's file with it.
        let one = store.prepare(png(64, 64, 100 + round)).await.unwrap();
        let (in_a, in_b) = tokio::join!(
            images::add(&pool, store, a, &spine, &one),
            images::add(&pool, store, b, &inlay, &one),
        );
        assert!(in_a.is_err());
        in_b.unwrap();
        kept.extend(kept_as(&one.sha256));

        kept.sort();
        assert_eq!(files(data.path()), kept, "round {round}");
    }
    assert_eq!(image_file_rows(&pool).await, 16);
}

/// Write the files of images with these shades, with no rows naming
/// them: what a crash between writing and committing leaves, or what a
/// database that isn't the files' doesn't know.
async fn written(store: &Store, shades: impl IntoIterator<Item = u8>) -> Vec<String> {
    let mut hashes = Vec::new();
    for shade in shades {
        let prepared = store.prepare(png(40, 40, shade)).await.unwrap();
        store.write(&prepared).await.unwrap();
        hashes.push(prepared.sha256);
    }
    hashes
}

/// Name the files `hashes` with `image_files` rows, as the right database
/// does.
async fn name_files(pool: &PgPool, hashes: &[String]) {
    for sha256 in hashes {
        sqlx::query(
            "INSERT INTO image_files (sha256, mime_type, width, height, byte_size) \
             VALUES ($1, 'image/png', 40, 40, 1)",
        )
        .bind(sha256)
        .execute(pool)
        .await
        .unwrap();
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn files_no_row_names_are_set_aside_at_startup(pool: PgPool) {
    let Setup {
        mut browser,
        state,
        data,
    } = setup(&pool).await;
    let (a, _) = release(&mut browser, 1, None, None).await;
    let in_a = uploaded(&mut browser, a, &png(40, 40, 5), "front", None).await;
    let sha256 = in_a["sha256"].as_str().unwrap();

    // What a crash between writing a file and committing its row leaves:
    // the file, and maybe only some of its thumbnails.
    let orphan = written(&state.images, [6]).await.remove(0);
    let half = written(&state.images, [7]).await.remove(0);
    std::fs::remove_file(state.images.thumbnail_path(&half, 512).unwrap()).unwrap();
    // Anything not named by a hash is left alone.
    let stray = data
        .path()
        .join("images")
        .join(&sha256[..2])
        .join("notes.txt");
    std::fs::write(&stray, "mine").unwrap();
    assert_eq!(files(data.path()).len(), 9);

    let swept = images::sweep(&pool, &state.images).await.unwrap();
    assert_eq!(
        swept,
        images::Swept {
            quarantined: 2,
            kept: 1,
            ..Default::default()
        }
    );
    let mut expected = kept_as(sha256).to_vec();
    expected.push("notes.txt".to_owned());
    expected.sort();
    assert_eq!(files(data.path()), expected);
    let mut set_aside = kept_as(&orphan).to_vec();
    set_aside.extend(kept_as(&half).into_iter().take(2));
    set_aside.sort();
    assert_eq!(quarantined(data.path()), set_aside);
    let served = browser.get_raw(&format!("/api/images/{sha256}"), &[]).await;
    assert_eq!(served.status, StatusCode::OK);

    // They stay in quarantine for a while, then go.
    let now = chrono::Utc::now();
    let soon = now + chrono::Duration::days(images::QUARANTINE_DAYS - 1);
    let swept = images::sweep_at(&pool, &state.images, soon).await.unwrap();
    assert_eq!(swept.expired, 0);
    assert_eq!(quarantined(data.path()), set_aside);
    let later = now + chrono::Duration::days(images::QUARANTINE_DAYS + 1);
    let swept = images::sweep_at(&pool, &state.images, later).await.unwrap();
    assert_eq!(
        swept,
        images::Swept {
            expired: 2,
            kept: 1,
            ..Default::default()
        }
    );
    assert_eq!(quarantined(data.path()), Vec::<String>::new());
    assert_eq!(files(data.path()), expected);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn against_an_empty_database_the_files_are_kept(pool: PgPool) {
    let Setup { state, data, .. } = setup(&pool).await;
    // A library of images, and a database that names none of them: a
    // fresh or wrong DISCURATOR_DATABASE_URL, or a restore done in the
    // wrong order.
    let library = written(&state.images, 0..=images::SWEEP_MAX as u8).await;
    let before = files(data.path());
    assert_eq!(before.len(), 3 * (images::SWEEP_MAX + 1));

    let swept = images::sweep(&pool, &state.images).await.unwrap();
    assert_eq!(
        swept,
        images::Swept {
            refused: Some(images::SWEEP_MAX + 1),
            kept: images::SWEEP_MAX + 1,
            ..Default::default()
        }
    );
    assert_eq!(files(data.path()), before);
    assert_eq!(quarantined(data.path()), Vec::<String>::new());

    // Once the database is the right one, nothing is set aside.
    name_files(&pool, &library).await;
    let swept = images::sweep(&pool, &state.images).await.unwrap();
    assert_eq!(swept.refused, None);
    assert_eq!(swept.quarantined, 0);
    assert_eq!(files(data.path()), before);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_few_files_set_aside_come_back_once_rows_name_them(pool: PgPool) {
    let Setup { state, data, .. } = setup(&pool).await;
    // A small library against a database that names none of it: few
    // enough to be what crashes leave, so they are set aside.
    let library = written(&state.images, 20..23).await;
    let swept = images::sweep(&pool, &state.images).await.unwrap();
    assert_eq!(swept.quarantined, 3);
    assert_eq!(files(data.path()), Vec::<String>::new());
    assert_eq!(quarantined(data.path()).len(), 9);

    // The right database is back, naming two of them; the third was a
    // crash's after all. One of the two was added again meanwhile.
    name_files(&pool, &library[..2]).await;
    let again = state.images.prepare(png(40, 40, 21)).await.unwrap();
    state.images.write(&again).await.unwrap();
    let swept = images::sweep(&pool, &state.images).await.unwrap();
    assert_eq!(
        swept,
        images::Swept {
            restored: 2,
            kept: 2,
            ..Default::default()
        }
    );
    let mut back: Vec<String> = library[..2].iter().flat_map(|s| kept_as(s)).collect();
    back.sort();
    assert_eq!(files(data.path()), back);
    let mut left = kept_as(&library[2]).to_vec();
    left.sort();
    assert_eq!(quarantined(data.path()), left);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn files_are_served_for_good(pool: PgPool) {
    let Setup { mut browser, .. } = setup(&pool).await;
    let (id, _) = release(&mut browser, 1, None, None).await;
    let bytes = png(1000, 400, 9);
    let image = uploaded(&mut browser, id, &bytes, "front", None).await;
    let sha256 = image["sha256"].as_str().unwrap();

    let served = browser.get_raw(&format!("/api/images/{sha256}"), &[]).await;
    assert_eq!(served.status, StatusCode::OK);
    assert_eq!(served.body.as_ref(), bytes.as_slice());
    assert_eq!(served.headers["content-type"], "image/png");
    assert_eq!(
        served.headers["cache-control"],
        "private, max-age=31536000, immutable"
    );
    assert_eq!(served.headers["x-content-type-options"], "nosniff");
    let etag = served.headers["etag"].to_str().unwrap().to_owned();
    assert_eq!(etag, format!("\"{sha256}\""));
    let again = browser
        .get_raw(
            &format!("/api/images/{sha256}"),
            &[("if-none-match", &etag)],
        )
        .await;
    assert_eq!(again.status, StatusCode::NOT_MODIFIED);
    assert!(again.body.is_empty());

    for (size, expected) in [(256, (256, 102)), (512, (512, 205))] {
        let thumbnail = browser
            .get_raw(&format!("/api/images/{sha256}/thumbnails/{size}"), &[])
            .await;
        assert_eq!(thumbnail.status, StatusCode::OK);
        assert_eq!(thumbnail.headers["content-type"], "image/jpeg");
        assert_eq!(
            thumbnail.headers["cache-control"],
            "private, max-age=31536000, immutable"
        );
        let decoded = image::load_from_memory(&thumbnail.body).unwrap();
        assert_eq!((decoded.width(), decoded.height()), expected);
    }

    for missing in [
        format!("/api/images/{sha256}/thumbnails/300"),
        format!("/api/images/{}", "0".repeat(64)),
        format!("/api/images/{}", sha256.to_uppercase()),
        "/api/images/..%2F..%2Fsecret.key".to_owned(),
        "/api/images/abc".to_owned(),
    ] {
        let served = browser.get_raw(&missing, &[]).await;
        assert_eq!(served.status, StatusCode::NOT_FOUND, "{missing}");
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn nobody_signed_in_gets_nothing(pool: PgPool) {
    let Setup {
        mut browser, state, ..
    } = setup(&pool).await;
    let (id, _) = release(&mut browser, 1, Some(THE_WALL_MBID), None).await;
    let image = uploaded(&mut browser, id, &png(10, 10, 1), "front", None).await;
    let sha256 = image["sha256"].as_str().unwrap();

    let mut stranger = Browser::new(router(state));
    for uri in [
        format!("/api/releases/{id}/images"),
        format!("/api/images/{sha256}"),
        format!("/api/images/{sha256}/thumbnails/256"),
        format!("/api/releases/{id}/image-sources/cover_art_archive"),
    ] {
        let response = stranger.get_raw(&uri, &[]).await;
        assert_eq!(response.status, StatusCode::UNAUTHORIZED, "{uri}");
        assert_eq!(response.json()["code"], "unauthenticated");
    }
    let refused = upload(&mut stranger, id, &png(10, 10, 2), "back", None).await;
    assert_error(&refused, StatusCode::UNAUTHORIZED, "unauthenticated");
    for (method, uri, body) in [
        (
            "PATCH",
            format!("/api/releases/{id}/images/{}", image["id"]),
            json!({"kind": "back"}),
        ),
        (
            "PUT",
            format!("/api/releases/{id}/images/order"),
            json!({"image_ids": [image["id"]]}),
        ),
        (
            "POST",
            format!("/api/releases/{id}/image-sources/discogs"),
            json!({"images": "all"}),
        ),
        (
            "DELETE",
            format!("/api/releases/{id}/images/{}", image["id"]),
            Value::Null,
        ),
    ] {
        let request = axum::http::Request::builder()
            .method(method)
            .uri(&uri)
            .header("content-type", "application/json");
        let body = match body {
            Value::Null => axum::body::Body::empty(),
            body => axum::body::Body::from(body.to_string()),
        };
        let response = stranger.send(request, body).await;
        assert_error(&response, StatusCode::UNAUTHORIZED, "unauthenticated");
    }
    assert_eq!(images(&mut browser, id).await.len(), 1);
}

// --- The Cover Art Archive ---

async fn setup_archive(pool: &PgPool, max_bytes: u64) -> (FakeCoverArtArchive, Setup) {
    let fake = FakeCoverArtArchive::start().await;
    let client = fake.client();
    let setup = setup_with(pool, max_bytes, |state| state.cover_art_archive = client).await;
    (fake, setup)
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_cover_art_archive_is_imported_by_type(pool: PgPool) {
    let (
        fake,
        Setup {
            mut browser, data, ..
        },
    ) = setup_archive(&pool, 32 * 1024 * 1024).await;
    let (id, media) = release(&mut browser, 1, Some(THE_WALL_MBID), None).await;

    let listed = browser
        .get(&format!(
            "/api/releases/{id}/image-sources/cover_art_archive"
        ))
        .await;
    assert_status(&listed, StatusCode::OK);
    assert_eq!(listed.body["source"], "cover_art_archive");
    let kinds: Vec<(&str, &str)> = listed.body["images"]
        .as_array()
        .unwrap()
        .iter()
        .map(|image| {
            (
                image["source_id"].as_str().unwrap(),
                image["kind"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        kinds,
        [
            (THE_WALL_FRONT, "front"),
            ("34513371973", "other"), // Front, not the chosen one
            ("34513372559", "obi"),
            ("34513373173", "other"), // Front, Sticker
            ("34513373547", "back"),
            ("34513374127", "inlay"), // Tray
            ("34513374622", "other"), // Liner
            ("34513374925", "other"), // Liner
            ("34513375492", "booklet"),
            ("34513376079", "booklet"),
            ("34513376606", "booklet"),
            ("34513376908", "booklet"),
            ("34513377422", "booklet"),
            ("34513377708", "other"),
            ("34513378267", "cd"), // Medium
        ]
    );
    let first = &listed.body["images"][0];
    assert_eq!(first["types"], json!(["Front"]));
    assert_eq!(first["image_id"], Value::Null);
    assert_eq!(
        first["thumbnail_url"],
        format!(
            "{}/release/{THE_WALL_MBID}/{THE_WALL_FRONT}-250.jpg",
            fake.url
        )
    );
    assert_eq!(listed.body["images"][14]["medium_id"], media[0]);
    assert_eq!(
        listed.body["images"][3]["comment"],
        "plastic insert \\ overlay"
    );

    // Asked through the archive's redirects, with MusicBrainz's User-Agent.
    let requests = fake.requests();
    assert_eq!(
        requests.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(),
        [
            format!("/release/{THE_WALL_MBID}"),
            format!("/download/mbid-{THE_WALL_MBID}/index.json"),
        ]
    );
    assert!(requests[0].user_agent.contains("example.invalid"));
    fake.clear_requests();

    let imported = browser
        .post(
            &format!("/api/releases/{id}/image-sources/cover_art_archive"),
            Some(json!({"images": "all"})),
        )
        .await;
    assert_status(&imported, StatusCode::OK);
    assert_eq!(imported.body["skipped"], json!([]));
    let added = imported.body["added"].as_array().unwrap();
    assert_eq!(added.len(), 15);
    assert_eq!(added[0]["kind"], "front");
    assert_eq!(added[0]["source"], "cover_art_archive");
    assert_eq!(added[0]["source_id"], THE_WALL_FRONT);
    assert_eq!(
        added[0]["source_url"],
        format!("{}/release/{THE_WALL_MBID}/{THE_WALL_FRONT}.jpg", fake.url)
    );
    assert_eq!(added[0]["mime_type"], "image/jpeg");
    assert_eq!(
        (added[0]["width"].as_i64(), added[0]["height"].as_i64()),
        (Some(48), Some(64))
    );
    let stored = std::fs::read(
        data.path()
            .join("images")
            .join(&added[0]["sha256"].as_str().unwrap()[..2])
            .join(added[0]["sha256"].as_str().unwrap()),
    )
    .unwrap();
    assert_eq!(
        stored,
        FakeCoverArtArchive::file(THE_WALL_MBID, &format!("{THE_WALL_FRONT}.jpg"))
    );
    assert_eq!(added[14]["kind"], "cd");
    assert_eq!(added[14]["medium_id"], media[0]);
    let listed = layout(&images(&mut browser, id).await);
    assert_eq!(listed.len(), 15);
    assert_eq!(listed.iter().filter(|image| image.1 == "front").count(), 1);
    assert_eq!(listed[13].3, 14);
    // Each image through its redirect.
    let paths: Vec<String> = fake.requests().into_iter().map(|r| r.path).collect();
    // The listing again, then each image.
    assert_eq!(paths.len(), 32, "{paths:?}");
    assert_eq!(paths[0], format!("/release/{THE_WALL_MBID}"));
    assert_eq!(
        paths[2],
        format!("/release/{THE_WALL_MBID}/{THE_WALL_FRONT}.jpg")
    );
    assert_eq!(
        paths[3],
        FakeCoverArtArchive::file_path(THE_WALL_MBID, &format!("{THE_WALL_FRONT}.jpg"))
    );

    // Again: nothing new.
    let again = browser
        .post(
            &format!("/api/releases/{id}/image-sources/cover_art_archive"),
            Some(json!({"images": "all"})),
        )
        .await;
    assert_status(&again, StatusCode::OK);
    assert_eq!(again.body["added"], json!([]));
    let reasons: Vec<&str> = again.body["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .map(|skipped| skipped["reason"].as_str().unwrap())
        .collect();
    assert_eq!(reasons, ["already_there"; 15]);
    let listed = browser
        .get(&format!(
            "/api/releases/{id}/image-sources/cover_art_archive"
        ))
        .await;
    assert_eq!(listed.body["images"][0]["image_id"], added[0]["id"]);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_cover_art_archive_front_is_taken_only_when_wanted(pool: PgPool) {
    let (_fake, Setup { mut browser, .. }) = setup_archive(&pool, 32 * 1024 * 1024).await;
    let (id, _) = release(&mut browser, 2, Some(UTADA_MBID), None).await;
    let own = uploaded(&mut browser, id, &png(10, 10, 1), "front", None).await;
    let uri = format!("/api/releases/{id}/image-sources/cover_art_archive");

    let listed = browser.get(&uri).await;
    // Its id is a string in the archive's listing.
    assert_eq!(listed.body["images"][0]["source_id"], "3988127354");
    let imported = browser
        .post(&uri, Some(json!({"images": ["3988127354"]})))
        .await;
    assert_status(&imported, StatusCode::OK);
    assert_eq!(imported.body["added"][0]["kind"], "other");
    let front = browser.get(&format!("/api/releases/{id}")).await.body["front_image"]["id"].clone();
    assert_eq!(front, own["id"]);

    // With set_front, it replaces the Release's.
    browser
        .delete(&format!(
            "/api/releases/{id}/images/{}",
            imported.body["added"][0]["id"]
        ))
        .await;
    let imported = browser
        .post(&uri, Some(json!({"images": "all", "set_front": true})))
        .await;
    assert_eq!(imported.body["added"][0]["kind"], "front");
    let kinds: Vec<String> = layout(&images(&mut browser, id).await)
        .into_iter()
        .map(|image| image.1)
        .collect();
    assert_eq!(kinds, ["other", "front"]);

    let refused = browser.post(&uri, Some(json!({"images": ["123"]}))).await;
    assert_error(&refused, StatusCode::BAD_REQUEST, "bad_request");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_cover_art_archive_fallbacks_and_failures(pool: PgPool) {
    let (fake, Setup { mut browser, .. }) = setup_archive(&pool, 20_000).await;
    let uri = |id: i64| format!("/api/releases/{id}/image-sources/cover_art_archive");

    // Not linked, or nothing there.
    let (unlinked, _) = release(&mut browser, 1, None, None).await;
    let refused = browser.get(&uri(unlinked)).await;
    assert_error(&refused, StatusCode::CONFLICT, "conflict");
    let (bare, _) = release(&mut browser, 1, Some(NO_ART_MBID), None).await;
    let listed = browser.get(&uri(bare)).await;
    assert_status(&listed, StatusCode::OK);
    assert_eq!(listed.body["images"], json!([]));

    // The front is too large as uploaded, so its 1200-pixel thumbnail comes
    // instead; the back isn't an image at all; the obi is fine.
    let (id, _) = release(&mut browser, 1, Some(THE_WALL_MBID), None).await;
    let original = FakeCoverArtArchive::file_path(THE_WALL_MBID, &format!("{THE_WALL_FRONT}.jpg"));
    fake.serve(&original, vec![0xFF; 30_000]);
    fake.serve(
        &FakeCoverArtArchive::file_path(THE_WALL_MBID, "34513373547.jpg"),
        b"<html>gone</html>".to_vec(),
    );
    fake.busy_for(1);
    let imported = browser
        .post(
            &uri(id),
            Some(json!({"images": [THE_WALL_FRONT, "34513373547", "34513372559"]})),
        )
        .await;
    assert_status(&imported, StatusCode::OK);
    let added = imported.body["added"].as_array().unwrap();
    assert_eq!(added.len(), 2, "{:?}", imported.body);
    assert_eq!(added[0]["kind"], "front");
    assert_eq!(
        added[0]["source_url"],
        format!(
            "{}/release/{THE_WALL_MBID}/{THE_WALL_FRONT}-1200.jpg",
            fake.url
        )
    );
    assert_eq!(added[1]["kind"], "obi");
    assert_eq!(imported.body["skipped"][0]["source_id"], "34513373547");
    assert_eq!(imported.body["skipped"][0]["reason"], "failed");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_cover_art_archive_listing_over_the_size_limit_is_refused(pool: PgPool) {
    let fake = FakeCoverArtArchive::start().await;
    // The Wall's listing is 11 KB.
    let client = CoverArtArchive::new(cover_art_archive::Settings {
        max_listing_bytes: 1024,
        ..fake.client().settings().clone()
    });
    let Setup { mut browser, .. } =
        setup_with(&pool, 20_000, |state| state.cover_art_archive = client).await;
    let (id, _) = release(&mut browser, 1, Some(THE_WALL_MBID), None).await;
    let listed = browser
        .get(&format!(
            "/api/releases/{id}/image-sources/cover_art_archive"
        ))
        .await;
    assert_error(&listed, StatusCode::BAD_GATEWAY, "upstream");
    assert_eq!(
        listed.body["message"],
        "the Cover Art Archive's answer was too large"
    );
}

// --- Discogs ---

/// A fake Discogs whose release 7789130 has its images on `host`, and a
/// signed-in browser with a Collection linked to it.
async fn setup_discogs(pool: &PgPool) -> (FakeDiscogs, FakeImageHost, Setup) {
    let fake = FakeDiscogs::start().await;
    let host = FakeImageHost::start().await;
    let document = support::fake_discogs::fixture(&format!("release-{THE_WALL_DISCOGS}.json"));
    let document: Value = serde_json::from_str(
        &document
            .to_string()
            .replace("https://i.discogs.com", &host.url),
    )
    .unwrap();
    fake.serve(&format!("/releases/{THE_WALL_DISCOGS}"), document);
    let client = fake.client();
    let mut setup = setup_with(pool, 32 * 1024 * 1024, |state| {
        state.discogs = client;
        state.secret_key = Some(SecretKey::generate());
    })
    .await;
    let collection = setup
        .browser
        .post("/api/collections", Some(json!({"name": "CDs"})))
        .await;
    let linked = setup
        .browser
        .put(
            &format!("/api/collections/{}/discogs", collection.body["id"]),
            json!({"token": TOKEN}),
        )
        .await;
    assert_status(&linked, StatusCode::OK);
    fake.clear_requests();
    (fake, host, setup)
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn discogs_images_are_imported(pool: PgPool) {
    let (fake, host, Setup { mut browser, .. }) = setup_discogs(&pool).await;
    let (id, _) = release(&mut browser, 2, None, Some(THE_WALL_DISCOGS)).await;
    let uri = format!("/api/releases/{id}/image-sources/discogs");

    let listed = browser.get(&uri).await;
    assert_status(&listed, StatusCode::OK);
    let images_listed = listed.body["images"].as_array().unwrap();
    assert_eq!(images_listed.len(), 12);
    assert_eq!(
        images_listed[0]["source_id"],
        "R-7789130-1713590211-6918.jpeg"
    );
    assert_eq!(images_listed[0]["kind"], "front");
    assert_eq!(images_listed[0]["types"], json!(["primary"]));
    assert_eq!(
        (
            images_listed[0]["width"].as_i64(),
            images_listed[0]["height"].as_i64()
        ),
        (Some(600), Some(519))
    );
    assert!(
        images_listed[1..]
            .iter()
            .all(|image| image["kind"] == "other")
    );
    // Asked with the Collection's token, and kept as the Release's snapshot.
    let asked = fake.requests();
    // The release, and its master (#860).
    assert_eq!(asked.len(), 2);
    assert!(
        asked
            .iter()
            .all(|request| request.token.as_deref() == Some(TOKEN))
    );
    let snapshots = browser.get(&format!("/api/releases/{id}/snapshots")).await;
    assert_eq!(snapshots.body["snapshots"][0]["source"], "discogs");

    let second = images_listed[1]["source_id"].as_str().unwrap().to_owned();
    let imported = browser
        .post(
            &uri,
            Some(json!({"images": ["R-7789130-1713590211-6918.jpeg", second]})),
        )
        .await;
    assert_status(&imported, StatusCode::OK);
    let added = imported.body["added"].as_array().unwrap();
    assert_eq!(added.len(), 2, "{:?}", imported.body);
    assert_eq!(added[0]["kind"], "front");
    assert_eq!(added[0]["source"], "discogs");
    assert_eq!(added[1]["kind"], "other");
    let first_path = images_listed[0]["image_url"]
        .as_str()
        .unwrap()
        .strip_prefix(&host.url)
        .unwrap()
        .to_owned();
    let served = browser
        .get_raw(added[0]["url"].as_str().unwrap(), &[])
        .await;
    assert_eq!(
        served.body.as_ref(),
        FakeImageHost::file(&first_path).as_slice()
    );
    // The image host never sees the token.
    let fetched = host.requests();
    assert_eq!(fetched.len(), 2);
    assert!(
        fetched
            .iter()
            .all(|request| request.authorization.is_none())
    );
    assert!(fetched[0].user_agent.contains("example.invalid"));

    let front = browser.get(&format!("/api/releases/{id}")).await.body["front_image"]["id"].clone();
    assert_eq!(front, added[0]["id"]);

    // A Release without a Discogs link.
    let (unlinked, _) = release(&mut browser, 1, None, None).await;
    let refused = browser
        .get(&format!("/api/releases/{unlinked}/image-sources/discogs"))
        .await;
    assert_error(&refused, StatusCode::CONFLICT, "conflict");
    let refused = browser
        .get(&format!("/api/releases/{id}/image-sources/upload"))
        .await;
    assert_error(&refused, StatusCode::NOT_FOUND, "not_found");
}

/// The real Cover Art Archive, through its redirects:
/// `cargo test -p discurator-server --test integration images::the_real_cover_art_archive -- --ignored --exact`.
#[tokio::test]
#[ignore = "reaches coverartarchive.org"]
async fn the_real_cover_art_archive() {
    use discurator_server::images::cover_art_archive::{
        CoverArtArchive, DEFAULT_BASE_URL, Settings, kind,
    };
    let archive = CoverArtArchive::new(Settings::new(
        DEFAULT_BASE_URL,
        "Discurator/test ( https://example.invalid/ )",
    ));
    let listing = archive
        .release(THE_WALL_MBID.parse().unwrap())
        .await
        .unwrap();
    let front = listing
        .images
        .iter()
        .find(|image| kind(image) == discurator_server::images::ImageKind::Front)
        .expect("a front");
    let thumbnail = front.small_thumbnail().unwrap();
    assert!(
        thumbnail.starts_with("https://coverartarchive.org/"),
        "{thumbnail}"
    );
    let download = archive.download(&thumbnail, 1_000_000).await.unwrap();
    assert!(
        discurator_server::images::store::prepare(download.bytes, 1_000_000).is_ok(),
        "the thumbnail decodes"
    );
    let none = archive.release(NO_ART_MBID.parse().unwrap()).await.unwrap();
    assert!(none.images.is_empty());
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_reorder_from_an_older_order_is_refused(pool: PgPool) {
    let Setup { mut browser, .. } = setup(&pool).await;
    let (id, _) = release(&mut browser, 1, None, None).await;
    let mut own = Vec::new();
    for shade in 1..=2 {
        own.push(
            uploaded(&mut browser, id, &png(5, 5, shade), "booklet", None).await["id"]
                .as_i64()
                .unwrap(),
        );
    }
    let url = format!("/api/releases/{id}/images/order");
    let reorder = async |browser: &mut Browser, if_match: &str, ids: &[i64]| {
        let request = Request::put(&url)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::IF_MATCH, if_match);
        let body = json!({"image_ids": ids}).to_string();
        browser.send(request, Body::from(body)).await
    };
    let listed = browser.get(&format!("/api/releases/{id}/images")).await;
    assert_eq!(listed.headers[header::ETAG], "\"1\"");
    assert_eq!(listed.body["order_revision"], 1);

    // Two editors reorder from the same order: the first goes through, and
    // the second is refused instead of putting its order back (#283).
    let mine = reorder(&mut browser, "\"1\"", &[own[1], own[0]]).await;
    assert_status(&mine, StatusCode::OK);
    assert_eq!(mine.headers[header::ETAG], "\"2\"");
    assert_eq!(mine.body["order_revision"], 2);
    let theirs = reorder(&mut browser, "\"1\"", &[own[0], own[1]]).await;
    assert_error(
        &theirs,
        StatusCode::PRECONDITION_FAILED,
        "precondition_failed",
    );
    assert_eq!(images(&mut browser, id).await[0]["id"], own[1]);

    // From the order it has now, it goes through.
    let again = reorder(&mut browser, "\"2\"", &[own[0], own[1]]).await;
    assert_status(&again, StatusCode::OK);
    assert_eq!(images(&mut browser, id).await[0]["id"], own[0]);
}
