//! Photos of one Copy (#85): uploading, ordering, captions and deleting
//! them, their files kept with the Release images' and collected once
//! nothing uses them, and who may see and change them.

use crate::support;

use std::{path::PathBuf, sync::Arc};

use axum::http::StatusCode;
use discurator_server::{
    AppState,
    auth::{self, Auth, Identity, session},
    images::store::Store,
    router,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{Browser, Part, Response, fake_images::jpeg};

/// A temporary data directory, removed when dropped.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        let mut name = [0u8; 8];
        getrandom::fill(&mut name).unwrap();
        let name: String = name.iter().map(|b| format!("{b:02x}")).collect();
        let path = std::env::temp_dir().join(format!("discurator-copy-photos-{name}"));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Setup {
    state: AppState,
    _data: Dir,
}

fn setup(pool: &PgPool) -> Setup {
    let data = Dir::new();
    let mut state = support::state(pool.clone());
    state.auth = Arc::new(Auth::default());
    state.images = Store::open(Some(&data.0), 32 * 1024 * 1024).unwrap();
    Setup { state, _data: data }
}

async fn browser(pool: &PgPool, state: &AppState, name: &str) -> (i64, Browser) {
    let user = auth::sign_in(
        pool,
        &Identity {
            issuer: "https://idp.example.test".to_owned(),
            subject: name.to_lowercase(),
            name: name.to_owned(),
            email: None,
        },
    )
    .await
    .unwrap();
    let token = session::create(pool, user.id, support::SESSION_LIFETIME)
        .await
        .unwrap();
    let mut browser = Browser::new(router(state.clone()));
    browser.cookies.insert(session::COOKIE.to_owned(), token);
    (user.id, browser)
}

fn assert_status(response: &Response, status: StatusCode) {
    assert_eq!(response.status, status, "{:?}", response.body);
}

async fn created(response: Response) -> Value {
    assert_status(&response, StatusCode::CREATED);
    response.body
}

fn id(value: &Value) -> i64 {
    value["id"].as_i64().unwrap()
}

/// A Release and a Copy of it in a Collection of the browser's User.
/// Returns the Collection's, the Release's and the Copy's ids.
async fn copy(browser: &mut Browser) -> (i64, i64, i64) {
    let artist = created(
        browser
            .post(
                "/api/artists",
                Some(json!({"name": {"original": "Example Artist"}})),
            )
            .await,
    )
    .await;
    let release = created(
        browser
            .post(
                "/api/releases",
                Some(json!({
                    "title": {"original": "Example Songs"},
                    "artist_credit": {"entries": [{"artist_id": id(&artist)}]},
                    "media": [{"position": 1}],
                })),
            )
            .await,
    )
    .await;
    let collection = created(
        browser
            .post("/api/collections", Some(json!({"name": "CDs"})))
            .await,
    )
    .await;
    let copy = created(
        browser
            .post(
                "/api/copies",
                Some(json!({"release_id": id(&release), "collection_id": id(&collection)})),
            )
            .await,
    )
    .await;
    (id(&collection), id(&release), id(&copy))
}

async fn upload(browser: &mut Browser, copy: i64, bytes: &[u8], caption: Option<&str>) -> Response {
    let mut parts = vec![Part::File("file", "photo.jpg", "image/jpeg", bytes)];
    if let Some(caption) = caption {
        parts.push(Part::Text("caption", caption));
    }
    browser
        .upload(&format!("/api/copies/{copy}/photos"), &parts)
        .await
}

async fn photos(browser: &mut Browser, copy: i64) -> Vec<Value> {
    let response = browser.get(&format!("/api/copies/{copy}/photos")).await;
    assert_status(&response, StatusCode::OK);
    response.body.as_array().unwrap().clone()
}

fn captions(photos: &[Value]) -> Vec<Value> {
    photos.iter().map(|p| p["caption"].clone()).collect()
}

fn original(state: &AppState, sha256: &str) -> PathBuf {
    state.images.original_path(sha256).unwrap()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn photos_are_added_ordered_captioned_and_deleted(pool: PgPool) {
    let setup = setup(&pool);
    let (_, mut kim) = browser(&pool, &setup.state, "Kim").await;
    let (_, _, copy) = copy(&mut kim).await;

    let first = created(
        upload(
            &mut kim,
            copy,
            &jpeg("damage", 64, 48),
            Some("  Crack in the hinge "),
        )
        .await,
    )
    .await;
    assert_eq!(first["position"], 1);
    assert_eq!(first["caption"], "Crack in the hinge");
    assert_eq!(first["mime_type"], "image/jpeg");
    assert_eq!(
        (first["width"].as_i64(), first["height"].as_i64()),
        (Some(64), Some(48))
    );
    let second = created(upload(&mut kim, copy, &jpeg("signature", 32, 32), None).await).await;
    let third = created(
        upload(
            &mut kim,
            copy,
            &jpeg("sticker", 32, 32),
            Some("Hype sticker"),
        )
        .await,
    )
    .await;
    assert_eq!(second["position"], 2);
    assert_eq!(second["caption"], Value::Null);
    // The Copy counts them.
    let got = kim.get(&format!("/api/copies/{copy}")).await.body;
    assert_eq!(got["photo_count"], 3);

    // The same bytes twice is one photo.
    let again = upload(&mut kim, copy, &jpeg("damage", 64, 48), None).await;
    assert_status(&again, StatusCode::CONFLICT);
    // Something that isn't an image isn't kept.
    let text = upload(&mut kim, copy, b"not an image", None).await;
    assert_status(&text, StatusCode::UNSUPPORTED_MEDIA_TYPE);

    // A caption is changed, and cleared.
    let uri = format!("/api/copies/{copy}/photos/{}", id(&second));
    let signed = kim
        .patch(&uri, json!({"caption": "Signed on the inlay"}))
        .await;
    assert_status(&signed, StatusCode::OK);
    assert_eq!(signed.body["caption"], "Signed on the inlay");
    let long = kim.patch(&uri, json!({"caption": "x".repeat(201)})).await;
    assert_status(&long, StatusCode::BAD_REQUEST);

    // Reordered: the list must name each exactly once.
    let order = format!("/api/copies/{copy}/photos/order");
    let partial = kim
        .put(&order, json!({"photo_ids": [id(&third), id(&first)]}))
        .await;
    assert_status(&partial, StatusCode::BAD_REQUEST);
    let reordered = kim
        .put(
            &order,
            json!({"photo_ids": [id(&third), id(&first), id(&second)]}),
        )
        .await;
    assert_status(&reordered, StatusCode::OK);
    assert_eq!(
        captions(&photos(&mut kim, copy).await),
        [
            json!("Hype sticker"),
            json!("Crack in the hinge"),
            json!("Signed on the inlay")
        ]
    );

    // Deleting one closes the gap.
    let deleted = kim
        .delete(&format!("/api/copies/{copy}/photos/{}", id(&first)))
        .await;
    assert_status(&deleted, StatusCode::NO_CONTENT);
    let left = photos(&mut kim, copy).await;
    let positions: Vec<i64> = left
        .iter()
        .map(|p| p["position"].as_i64().unwrap())
        .collect();
    assert_eq!(positions, [1, 2]);
    assert_eq!(
        captions(&left),
        [json!("Hype sticker"), json!("Signed on the inlay")]
    );
    let missing = kim
        .delete(&format!("/api/copies/{copy}/photos/{}", id(&first)))
        .await;
    assert_status(&missing, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_photos_file_is_kept_with_the_release_images_and_collected_when_unused(pool: PgPool) {
    let setup = setup(&pool);
    let (_, mut kim) = browser(&pool, &setup.state, "Kim").await;
    let (_, release, copy) = copy(&mut kim).await;
    let bytes = jpeg("shared", 40, 40);

    // The same bytes as a Release image and as a photo: one file.
    let image = created(
        kim.upload(
            &format!("/api/releases/{release}/images"),
            &[
                Part::Text("kind", "other"),
                Part::File("file", "a.jpg", "image/jpeg", &bytes),
            ],
        )
        .await,
    )
    .await;
    let photo = created(upload(&mut kim, copy, &bytes, None).await).await;
    let sha256 = photo["sha256"].as_str().unwrap().to_owned();
    assert_eq!(image["sha256"], photo["sha256"]);
    let files: i64 = sqlx::query_scalar("SELECT count(*) FROM image_files")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(files, 1);

    // Deleting the Release image keeps the file: the photo uses it.
    let gone = kim
        .delete(&format!("/api/releases/{release}/images/{}", id(&image)))
        .await;
    assert_status(&gone, StatusCode::NO_CONTENT);
    assert!(original(&setup.state, &sha256).exists());
    let served = kim.get_raw(&format!("/api/images/{sha256}"), &[]).await;
    assert_eq!(served.status, StatusCode::OK);
    let thumbnail = kim
        .get_raw(&format!("/api/images/{sha256}/thumbnails/256"), &[])
        .await;
    assert_eq!(thumbnail.status, StatusCode::OK);

    // Deleting the Copy deletes its photos, and the file nothing uses.
    let other = created(upload(&mut kim, copy, &jpeg("only the photo", 20, 20), None).await).await;
    let other_sha = other["sha256"].as_str().unwrap().to_owned();
    let deleted = kim.delete(&format!("/api/copies/{copy}")).await;
    assert_status(&deleted, StatusCode::NO_CONTENT);
    for sha in [&sha256, &other_sha] {
        assert!(!original(&setup.state, sha).exists(), "{sha} is still kept");
    }
    let photos: i64 = sqlx::query_scalar("SELECT count(*) FROM copy_images")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(photos, 0);
    let served = kim.get_raw(&format!("/api/images/{sha256}"), &[]).await;
    assert_eq!(served.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn photos_are_seen_by_whoever_sees_the_collection_and_changed_by_whoever_edits_it(
    pool: PgPool,
) {
    let setup = setup(&pool);
    let (_, mut kim) = browser(&pool, &setup.state, "Kim").await;
    let (_, mut sam) = browser(&pool, &setup.state, "Sam").await;
    let (collection, _, copy) = copy(&mut kim).await;
    let photo = created(upload(&mut kim, copy, &jpeg("private", 30, 30), None).await).await;
    let sha256 = photo["sha256"].as_str().unwrap().to_owned();
    let list = format!("/api/copies/{copy}/photos");
    let file = format!("/api/images/{sha256}");

    // The household may change it, as every Collection by default.
    assert_status(&sam.get(&list).await, StatusCode::OK);
    created(upload(&mut sam, copy, &jpeg("by sam", 30, 30), None).await).await;

    // Shared to see: Sam sees the photos, and changes none.
    let shared = kim
        .put(
            &format!("/api/collections/{collection}/sharing"),
            json!({"household_access": "view"}),
        )
        .await;
    assert_status(&shared, StatusCode::OK);
    assert_status(&sam.get(&list).await, StatusCode::OK);
    assert_eq!(sam.get_raw(&file, &[]).await.status, StatusCode::OK);
    let refused = upload(&mut sam, copy, &jpeg("refused", 30, 30), None).await;
    assert_status(&refused, StatusCode::FORBIDDEN);
    let caption = sam
        .patch(&format!("{list}/{}", id(&photo)), json!({"caption": "no"}))
        .await;
    assert_status(&caption, StatusCode::FORBIDDEN);
    let delete = sam.delete(&format!("{list}/{}", id(&photo))).await;
    assert_status(&delete, StatusCode::FORBIDDEN);

    // Hidden: as if none of it existed, the file too.
    let hidden = kim
        .put(
            &format!("/api/collections/{collection}/sharing"),
            json!({"household_access": "hidden"}),
        )
        .await;
    assert_status(&hidden, StatusCode::OK);
    assert_status(&sam.get(&list).await, StatusCode::NOT_FOUND);
    assert_eq!(sam.get_raw(&file, &[]).await.status, StatusCode::NOT_FOUND);
    assert_eq!(
        sam.get_raw(&format!("{file}/thumbnails/512"), &[])
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    let refused = upload(&mut sam, copy, &jpeg("hidden", 30, 30), None).await;
    assert_status(&refused, StatusCode::NOT_FOUND);
    // The owner still has it all.
    assert_eq!(kim.get_raw(&file, &[]).await.status, StatusCode::OK);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_export_names_a_copys_photos(pool: PgPool) {
    let setup = setup(&pool);
    let (_, mut kim) = browser(&pool, &setup.state, "Kim").await;
    let (_, _, copy) = copy(&mut kim).await;
    let photo = created(
        upload(
            &mut kim,
            copy,
            &jpeg("exported", 30, 30),
            Some("Front, scuffed"),
        )
        .await,
    )
    .await;
    let export = kim.get("/api/export/json").await;
    assert_status(&export, StatusCode::OK);
    let exported = &export.body["releases"][0]["copies"][0];
    assert_eq!(exported["id"], copy);
    assert_eq!(
        exported["photos"],
        json!([{"position": 1, "caption": "Front, scuffed", "sha256": photo["sha256"], "mime_type": "image/jpeg"}])
    );
}
