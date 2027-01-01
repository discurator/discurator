//! Per-Collection permissions (#83): a Collection's household level, the
//! grants on top, its owner and Administrators, through every route that reads
//! or changes a Collection and what is in it, and the live events about them.

use crate::support;

use std::sync::Arc;

use axum::http::StatusCode;
use discurator_server::{
    AppState,
    access::{Access, Sharing},
    auth::{self, Auth, Identity, session},
    events::Bus,
    router, users,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{Browser, EventStream, Response};

/// A signed-in User: their id, a browser with their session, and the
/// session cookie, on an app publishing on `bus`.
pub(crate) struct Signed {
    pub(crate) id: i64,
    pub(crate) browser: Browser,
    pub(crate) cookie: String,
}

pub(crate) async fn sign_in(pool: &PgPool, bus: &Bus, name: &str, admin: bool) -> Signed {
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
    if admin {
        users::set_admin(pool, user.id, true).await.unwrap();
    }
    let token = session::create(pool, user.id, support::SESSION_LIFETIME)
        .await
        .unwrap();
    let mut browser = Browser::new(app(pool, bus));
    browser
        .cookies
        .insert(session::COOKIE.to_owned(), token.clone());
    Signed {
        id: user.id,
        browser,
        cookie: format!("{}={token}", session::COOKIE),
    }
}

pub(crate) fn app(pool: &PgPool, bus: &Bus) -> axum::Router {
    router(AppState {
        db: pool.clone(),
        auth: Arc::new(Auth::default()),
        events: bus.clone(),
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
    })
}

pub(crate) fn assert_status(response: &Response, status: StatusCode) {
    assert_eq!(response.status, status, "{:?}", response.body);
}

pub(crate) fn id(value: &Value) -> i64 {
    value["id"].as_i64().unwrap()
}

pub(crate) fn ids(value: &Value) -> Vec<i64> {
    value.as_array().unwrap().iter().map(id).collect()
}

pub(crate) async fn created(response: Response) -> Value {
    assert_status(&response, StatusCode::CREATED);
    response.body
}

/// A household: Kim, who owns a Collection with a Copy in it, and Sam and
/// Alex, who don't; the Release is everyone's.
pub(crate) struct Household {
    pub(crate) kim: Signed,
    pub(crate) sam: Signed,
    pub(crate) alex: Signed,
    pub(crate) ids: Ids,
}

/// The household's Collection, its Copy and the Copy's Release.
#[derive(Clone, Copy)]
pub(crate) struct Ids {
    pub(crate) collection: i64,
    pub(crate) copy: i64,
    pub(crate) release: i64,
}

pub(crate) async fn household(pool: &PgPool, bus: &Bus) -> Household {
    let mut kim = sign_in(pool, bus, "Kim", false).await;
    let sam = sign_in(pool, bus, "Sam", false).await;
    let alex = sign_in(pool, bus, "Alex", false).await;
    let artist = created(
        kim.browser
            .post(
                "/api/artists",
                Some(json!({"name": {"original": "Example Artist"}})),
            )
            .await,
    )
    .await;
    let release = created(
        kim.browser
            .post(
                "/api/releases",
                Some(release_body(id(&artist), "Example Songs")),
            )
            .await,
    )
    .await;
    let collection = created(
        kim.browser
            .post("/api/collections", Some(json!({"name": "Kim's CDs"})))
            .await,
    )
    .await;
    let copy = created(
        kim.browser
            .post(
                "/api/copies",
                Some(json!({"release_id": id(&release), "collection_id": id(&collection)})),
            )
            .await,
    )
    .await;
    Household {
        kim,
        sam,
        alex,
        ids: Ids {
            collection: id(&collection),
            copy: id(&copy),
            release: id(&release),
        },
    }
}

fn release_body(artist: i64, title: &str) -> Value {
    json!({
        "title": {"original": title},
        "artist_credit": {"entries": [{"artist_id": artist}]},
        "media": [{"position": 1}],
    })
}

pub(crate) async fn share(browser: &mut Browser, collection: i64, sharing: Value) -> Response {
    browser
        .put(&format!("/api/collections/{collection}/sharing"), sharing)
        .await
}

pub(crate) async fn shared(browser: &mut Browser, collection: i64, sharing: Value) -> Value {
    let response = share(browser, collection, sharing).await;
    assert_status(&response, StatusCode::OK);
    response.body
}

/// What `browser`'s User can see of the household's Collection: whether it
/// is listed, its own page, its Copy, the Copy list and summary, and the
/// Release's Copies.
pub(crate) async fn sees(browser: &mut Browser, house: Ids) -> bool {
    let listed = ids(&browser.get("/api/collections").await.body).contains(&house.collection);
    let page = browser
        .get(&format!("/api/collections/{}", house.collection))
        .await;
    let copy = browser.get(&format!("/api/copies/{}", house.copy)).await;
    let list = browser.get("/api/copies").await.body;
    let in_list = ids(&list["copies"]).contains(&house.copy);
    let summary = browser.get("/api/copies/summary").await.body["total"]
        .as_i64()
        .unwrap();
    let of_release = ids(&browser
        .get(&format!("/api/releases/{}/copies", house.release))
        .await
        .body)
    .contains(&house.copy);
    let all = [
        listed,
        page.status == StatusCode::OK,
        copy.status == StatusCode::OK,
        in_list,
        summary == 1,
        of_release,
    ];
    assert!(
        all.iter().all(|seen| *seen == all[0]),
        "sees only some of it: {all:?}"
    );
    if !all[0] {
        // As if it didn't exist.
        assert_status(&page, StatusCode::NOT_FOUND);
        assert_status(&copy, StatusCode::NOT_FOUND);
    }
    all[0]
}

/// Whether `browser`'s User may change the household's Copy: a 200, a 403
/// (seen, not changed) or a 404 (not seen).
pub(crate) async fn edits(browser: &mut Browser, house: Ids) -> StatusCode {
    let copy = browser.get(&format!("/api/copies/{}", house.copy)).await;
    if copy.status != StatusCode::OK {
        let response = browser
            .put(
                &format!("/api/copies/{}", house.copy),
                json!({"collection_id": house.collection, "notes": "tried"}),
            )
            .await;
        return response.status;
    }
    let response = browser
        .put(
            &format!("/api/copies/{}", house.copy),
            json!({"collection_id": house.collection, "notes": "changed"}),
        )
        .await;
    response.status
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_collection_is_the_households_to_change_until_its_owner_says_otherwise(pool: PgPool) {
    let bus = Bus::default();
    let mut house = household(&pool, &bus).await;
    let collection = house
        .sam
        .browser
        .get(&format!("/api/collections/{}", house.ids.collection))
        .await
        .body;
    assert_eq!(collection["household_access"], "edit");
    assert_eq!(collection["access"], "edit");
    assert_eq!(collection["may_share"], false);
    assert!(sees(&mut house.sam.browser, house.ids).await);
    assert_eq!(
        edits(&mut house.sam.browser, house.ids).await,
        StatusCode::OK
    );

    let mine = house
        .kim
        .browser
        .get(&format!("/api/collections/{}", house.ids.collection))
        .await
        .body;
    assert_eq!(mine["may_share"], true);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_hidden_collection_is_not_found_by_the_household(pool: PgPool) {
    let bus = Bus::default();
    let mut house = household(&pool, &bus).await;
    let sharing = shared(
        &mut house.kim.browser,
        house.ids.collection,
        json!({"household_access": "hidden"}),
    )
    .await;
    assert_eq!(sharing["household_access"], "hidden");
    assert_eq!(sharing["grants"], json!([]));

    assert!(!sees(&mut house.sam.browser, house.ids).await);
    assert_eq!(
        edits(&mut house.sam.browser, house.ids).await,
        StatusCode::NOT_FOUND
    );
    // Nor can anything be added to it, or its sharing read.
    let add = house
        .sam
        .browser
        .post(
            "/api/copies",
            Some(json!({"release_id": house.ids.release, "collection_id": house.ids.collection})),
        )
        .await;
    assert_status(&add, StatusCode::BAD_REQUEST);
    let sharing = house
        .sam
        .browser
        .get(&format!(
            "/api/collections/{}/sharing",
            house.ids.collection
        ))
        .await;
    assert_status(&sharing, StatusCode::NOT_FOUND);
    let delete = house
        .sam
        .browser
        .delete(&format!("/api/copies/{}", house.ids.copy))
        .await;
    assert_status(&delete, StatusCode::NOT_FOUND);
    // Nor what hangs off them.
    for uri in [
        format!("/api/collections/{}/discogs", house.ids.collection),
        format!("/api/copies/{}/rips", house.ids.copy),
    ] {
        let response = house.sam.browser.get(&uri).await;
        assert_status(&response, StatusCode::NOT_FOUND);
    }

    // Its owner still sees and changes everything.
    assert!(sees(&mut house.kim.browser, house.ids).await);
    assert_eq!(
        edits(&mut house.kim.browser, house.ids).await,
        StatusCode::OK
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_collection_shared_to_view_is_seen_and_not_changed(pool: PgPool) {
    let bus = Bus::default();
    let mut house = household(&pool, &bus).await;
    shared(
        &mut house.kim.browser,
        house.ids.collection,
        json!({"household_access": "view"}),
    )
    .await;

    assert!(sees(&mut house.sam.browser, house.ids).await);
    let page = house
        .sam
        .browser
        .get(&format!("/api/collections/{}", house.ids.collection))
        .await
        .body;
    assert_eq!(page["access"], "view");
    assert_eq!(
        edits(&mut house.sam.browser, house.ids).await,
        StatusCode::FORBIDDEN
    );
    let rename = house
        .sam
        .browser
        .put(
            &format!("/api/collections/{}", house.ids.collection),
            json!({"name": "Sam's now"}),
        )
        .await;
    assert_status(&rename, StatusCode::FORBIDDEN);
    let add = house
        .sam
        .browser
        .post(
            "/api/copies",
            Some(json!({"release_id": house.ids.release, "collection_id": house.ids.collection})),
        )
        .await;
    assert_status(&add, StatusCode::FORBIDDEN);
    let delete = house
        .sam
        .browser
        .delete(&format!("/api/collections/{}", house.ids.collection))
        .await;
    assert_status(&delete, StatusCode::FORBIDDEN);
    let sharing = house
        .sam
        .browser
        .get(&format!(
            "/api/collections/{}/sharing",
            house.ids.collection
        ))
        .await;
    assert_status(&sharing, StatusCode::FORBIDDEN);

    // A Copy of Sam's own can't be moved into it either.
    let own = created(
        house
            .sam
            .browser
            .post("/api/collections", Some(json!({"name": "Sam's CDs"})))
            .await,
    )
    .await;
    let mine = created(
        house
            .sam
            .browser
            .post(
                "/api/copies",
                Some(json!({"release_id": house.ids.release, "collection_id": id(&own)})),
            )
            .await,
    )
    .await;
    let moved = house
        .sam
        .browser
        .put(
            &format!("/api/copies/{}", id(&mine)),
            json!({"collection_id": house.ids.collection}),
        )
        .await;
    assert_status(&moved, StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_grant_adds_to_the_household_level(pool: PgPool) {
    let bus = Bus::default();
    let mut house = household(&pool, &bus).await;
    let sharing = shared(
        &mut house.kim.browser,
        house.ids.collection,
        json!({
            "household_access": "hidden",
            "grants": [
                {"user_id": house.sam.id, "access": "view"},
                {"user_id": house.alex.id, "access": "edit"},
            ],
        }),
    )
    .await;
    // By name.
    assert_eq!(
        sharing["grants"],
        json!([
            {"user": {"id": house.alex.id, "name": "Alex", "username": null}, "access": "edit"},
            {"user": {"id": house.sam.id, "name": "Sam", "username": null}, "access": "view"},
        ])
    );
    assert!(sees(&mut house.sam.browser, house.ids).await);
    assert_eq!(
        edits(&mut house.sam.browser, house.ids).await,
        StatusCode::FORBIDDEN
    );
    assert!(sees(&mut house.alex.browser, house.ids).await);
    assert_eq!(
        edits(&mut house.alex.browser, house.ids).await,
        StatusCode::OK
    );

    // A grant of `view` gives nothing when the household may edit.
    shared(
        &mut house.kim.browser,
        house.ids.collection,
        json!({"household_access": "edit", "grants": [{"user_id": house.sam.id, "access": "view"}]}),
    )
    .await;
    assert_eq!(
        edits(&mut house.sam.browser, house.ids).await,
        StatusCode::OK
    );

    // A grant of edit doesn't let them share it, or give it away.
    shared(
        &mut house.kim.browser,
        house.ids.collection,
        json!({"household_access": "hidden", "grants": [{"user_id": house.alex.id, "access": "edit"}]}),
    )
    .await;
    let reshare = share(
        &mut house.alex.browser,
        house.ids.collection,
        json!({"household_access": "edit"}),
    )
    .await;
    assert_status(&reshare, StatusCode::FORBIDDEN);
    let give = house
        .alex
        .browser
        .put(
            &format!("/api/collections/{}", house.ids.collection),
            json!({"name": "Kim's CDs", "owner_id": house.alex.id}),
        )
        .await;
    assert_status(&give, StatusCode::FORBIDDEN);
    // But they may rename it.
    let rename = house
        .alex
        .browser
        .put(
            &format!("/api/collections/{}", house.ids.collection),
            json!({"name": "Kim's discs"}),
        )
        .await;
    assert_status(&rename, StatusCode::OK);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn admins_see_and_share_everything(pool: PgPool) {
    let bus = Bus::default();
    let mut house = household(&pool, &bus).await;
    shared(
        &mut house.kim.browser,
        house.ids.collection,
        json!({"household_access": "hidden"}),
    )
    .await;
    let mut admin = sign_in(&pool, &bus, "Admin", true).await;
    assert!(sees(&mut admin.browser, house.ids).await);
    assert_eq!(edits(&mut admin.browser, house.ids).await, StatusCode::OK);
    let page = admin
        .browser
        .get(&format!("/api/collections/{}", house.ids.collection))
        .await
        .body;
    assert_eq!(page["may_share"], true);
    shared(
        &mut admin.browser,
        house.ids.collection,
        json!({"household_access": "view"}),
    )
    .await;
    assert!(sees(&mut house.sam.browser, house.ids).await);

    // An Administrator gives it away, as its owner may and nobody else.
    let given = admin
        .browser
        .put(
            &format!("/api/collections/{}", house.ids.collection),
            json!({"name": "Kim's CDs", "owner_id": house.sam.id}),
        )
        .await;
    assert_status(&given, StatusCode::OK);
    assert_eq!(given.body["owner"]["id"], house.sam.id);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn sharing_refuses_what_means_nothing(pool: PgPool) {
    let bus = Bus::default();
    let mut house = household(&pool, &bus).await;
    let uri = format!("/api/collections/{}/sharing", house.ids.collection);
    for (body, needle) in [
        (
            json!({"household_access": "view", "grants": [{"user_id": house.kim.id, "access": "view"}]}),
            "owner",
        ),
        (
            json!({"household_access": "view", "grants": [{"user_id": house.sam.id, "access": "hidden"}]}),
            "a Grant",
        ),
        (
            json!({"household_access": "view", "grants": [
                {"user_id": house.sam.id, "access": "view"},
                {"user_id": house.sam.id, "access": "edit"},
            ]}),
            "twice",
        ),
        (
            json!({"household_access": "view", "grants": [{"user_id": 999_999, "access": "view"}]}),
            "doesn't exist",
        ),
    ] {
        let response = house.kim.browser.put(&uri, body).await;
        assert_status(&response, StatusCode::BAD_REQUEST);
        let message = response.body["message"].as_str().unwrap();
        assert!(message.contains(needle), "{message:?} lacks {needle:?}");
    }
    // Nothing changed.
    let sharing = house.kim.browser.get(&uri).await;
    assert_status(&sharing, StatusCode::OK);
    assert_eq!(sharing.body["household_access"], "edit");
    assert_eq!(sharing.body["grants"], json!([]));

    // A change of sharing is a change of the Collection, and If-Match holds
    // it to the revision it started from.
    let revision = sharing.body["revision"].as_i64().unwrap();
    shared(
        &mut house.kim.browser,
        house.ids.collection,
        json!({"household_access": "view"}),
    )
    .await;
    let stale = house
        .kim
        .browser
        .send(
            axum::http::Request::put(&uri)
                .header("content-type", "application/json")
                .header("if-match", format!("\"{revision}\"")),
            axum::body::Body::from(json!({"household_access": "hidden"}).to_string()),
        )
        .await;
    assert_status(&stale, StatusCode::PRECONDITION_FAILED);
    let page = house
        .kim
        .browser
        .get(&format!("/api/collections/{}", house.ids.collection))
        .await
        .body;
    assert_eq!(page["revision"].as_i64().unwrap(), revision + 1);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn lists_and_counts_leave_out_what_a_user_may_not_see(pool: PgPool) {
    let bus = Bus::default();
    let mut house = household(&pool, &bus).await;
    // Sam has a Collection of their own, with a Copy of the same Release.
    let own = created(
        house
            .sam
            .browser
            .post("/api/collections", Some(json!({"name": "Sam's CDs"})))
            .await,
    )
    .await;
    created(
        house
            .sam
            .browser
            .post(
                "/api/copies",
                Some(json!({"release_id": house.ids.release, "collection_id": id(&own)})),
            )
            .await,
    )
    .await;
    let releases = |body: &Value| body["copies"][0]["count"].as_i64();
    let before = house.sam.browser.get("/api/releases").await.body;
    assert_eq!(releases(&before), Some(2), "{before}");

    shared(
        &mut house.kim.browser,
        house.ids.collection,
        json!({"household_access": "hidden"}),
    )
    .await;
    let after = house.sam.browser.get("/api/releases").await.body;
    assert_eq!(releases(&after), Some(1), "{after}");
    let summary = house.sam.browser.get("/api/copies/summary").await.body;
    assert_eq!(summary["total"], 1);
    // Asking for it by id is asking for nothing.
    let asked = house
        .sam
        .browser
        .get(&format!(
            "/api/copies?collection_id={}",
            house.ids.collection
        ))
        .await
        .body;
    assert_eq!(asked["total"], 0);
    let export = house.sam.browser.get("/api/export/json").await;
    assert_status(&export, StatusCode::OK);
    let exported: Vec<i64> = export.body["collections"]
        .as_array()
        .unwrap()
        .iter()
        .map(id)
        .collect();
    assert_eq!(exported, [id(&own)]);
    // The Users anyone may share with.
    let everyone = house.sam.browser.get("/api/users").await.body;
    let names: Vec<&str> = everyone
        .as_array()
        .unwrap()
        .iter()
        .map(|user| user["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Alex", "Kim", "Sam"]);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn refusals_over_a_releases_copies_count_only_those_a_user_may_see(pool: PgPool) {
    let bus = Bus::default();
    let mut house = household(&pool, &bus).await;
    // The Release gets a second Medium, which every Copy has a Disc of.
    let uri = format!("/api/releases/{}", house.ids.release);
    let current = house.kim.browser.get(&uri).await.body;
    let first = json!({"id": current["media"][0]["id"], "position": 1});
    let edit = |media: Value| {
        json!({
            "title": current["title"],
            "artist_credit": {"entries": [{"artist_id": current["artist_credit"]["entries"][0]["artist"]["id"]}]},
            "media": media,
        })
    };
    let two = house
        .kim
        .browser
        .put(&uri, edit(json!([first, {"position": 2}])))
        .await;
    assert_status(&two, StatusCode::OK);
    // Sam has a Collection of their own, with a Copy of the same Release,
    // and Kim's, with two Copies of it, and Sam's are each hidden from the
    // rest of the household.
    let own = created(
        house
            .sam
            .browser
            .post("/api/collections", Some(json!({"name": "Sam's CDs"})))
            .await,
    )
    .await;
    for (browser, collection) in [
        (&mut house.sam.browser, id(&own)),
        (&mut house.kim.browser, house.ids.collection),
    ] {
        created(
            browser
                .post(
                    "/api/copies",
                    Some(json!({"release_id": house.ids.release, "collection_id": collection})),
                )
                .await,
        )
        .await;
    }
    for (browser, collection) in [
        (&mut house.kim.browser, house.ids.collection),
        (&mut house.sam.browser, id(&own)),
    ] {
        shared(browser, collection, json!({"household_access": "hidden"})).await;
    }
    let mut admin = sign_in(&pool, &bus, "Robin", true).await;
    let refused = async |response: Response| {
        assert_status(&response, StatusCode::CONFLICT);
        assert_eq!(response.body["code"], "conflict");
        response.body["message"].as_str().unwrap().to_owned()
    };
    // Deleting the Release (#422). An Administrator sees all three Copies, Kim
    // their two, Sam their one, Alex none.
    let deleted = async |browser: &mut Browser| refused(browser.delete(&uri).await).await;
    assert_eq!(
        deleted(&mut admin.browser).await,
        "the Release has 3 Copies; delete them first",
    );
    assert_eq!(
        deleted(&mut house.kim.browser).await,
        "the Release has 2 Copies you can see, and others in Collections you can't; \
         all of them must be deleted first",
    );
    assert_eq!(
        deleted(&mut house.sam.browser).await,
        "the Release has 1 Copy you can see, and others in Collections you can't; \
         all of them must be deleted first",
    );
    assert_eq!(
        deleted(&mut house.alex.browser).await,
        "the Release has Copies in Collections you can't see; they must be deleted first",
    );

    // Leaving out the Medium they have Discs of (#424).
    let dropped =
        async |browser: &mut Browser| refused(browser.put(&uri, edit(json!([first]))).await).await;
    assert_eq!(
        dropped(&mut admin.browser).await,
        "Copies have Discs of Media this leaves out: Medium 2 (in 3 Copies); \
         keep those Media, or delete those Copies first",
    );
    assert_eq!(
        dropped(&mut house.kim.browser).await,
        "Copies have Discs of Media this leaves out: Medium 2 (in 2 Copies you can see, \
         and others in Collections you can't); keep those Media, or have those Copies \
         deleted first",
    );
    assert_eq!(
        dropped(&mut house.alex.browser).await,
        "Copies have Discs of Media this leaves out: Medium 2 (in Copies in Collections \
         you can't see); keep those Media, or have those Copies deleted first",
    );
    let release = house.alex.browser.get(&uri).await;
    assert_status(&release, StatusCode::OK);
    assert_eq!(release.body["media"].as_array().unwrap().len(), 2);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn events_about_a_collection_go_only_to_those_who_may_see_it(pool: PgPool) {
    let bus = Bus::default();
    bus.sharing().reload(&pool).await.unwrap();
    let mut house = household(&pool, &bus).await;
    let mut admin = sign_in(&pool, &bus, "Admin", true).await;
    let app = app(&pool, &bus);
    let mut sams = EventStream::open(&app, &house.sam.cookie, None).await;
    let mut admins = EventStream::open(&app, &admin.cookie, None).await;
    // Each starts with its id.
    sams.next().await;
    admins.next().await;

    // Hiding it tells Sam, who could see it until now.
    shared(
        &mut house.kim.browser,
        house.ids.collection,
        json!({"household_access": "hidden"}),
    )
    .await;
    let (_, event) = sams.next_event().await;
    assert_eq!(
        event,
        json!({"type": "collection_changed", "collection_id": house.ids.collection})
    );
    admins.next_event().await;

    // From then on nothing about it reaches Sam, and everything reaches the
    // Administrator.
    edits(&mut house.kim.browser, house.ids).await;
    let (_, event) = admins.next_event().await;
    assert_eq!(event["type"], "copy_changed");
    assert_eq!(event["copy_id"], house.ids.copy);
    // What isn't about a Collection still reaches everyone.
    created(
        house
            .kim
            .browser
            .post(
                "/api/artists",
                Some(json!({"name": {"original": "Another Artist"}})),
            )
            .await,
    )
    .await;
    let (_, event) = sams.next_event().await;
    assert_eq!(event["type"], "artist_changed", "{event}");
    assert!(sams.is_quiet().await);

    // Sharing it again tells Sam, and they hear about it once more.
    shared(
        &mut admin.browser,
        house.ids.collection,
        json!({"household_access": "hidden", "grants": [{"user_id": house.sam.id, "access": "view"}]}),
    )
    .await;
    let (_, event) = sams.next_event().await;
    assert_eq!(event["type"], "collection_changed");
    edits(&mut house.kim.browser, house.ids).await;
    let (_, event) = sams.next_event().await;
    assert_eq!(event["type"], "copy_changed");

    // A replay leaves out what the User may not see too.
    shared(
        &mut house.kim.browser,
        house.ids.collection,
        json!({"household_access": "hidden"}),
    )
    .await;
    let (last, _) = sams.next_event().await;
    edits(&mut house.kim.browser, house.ids).await;
    let mut replayed = EventStream::open(&app, &house.sam.cookie, Some(&last)).await;
    replayed.next().await;
    assert!(replayed.is_quiet().await);
}

/// `access_to_collection` in SQL and `Sharing::access` in Rust, for the
/// event bus, answer the same for every combination.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_database_and_the_directory_agree(pool: PgPool) {
    let bus = Bus::default();
    let owner = sign_in(&pool, &bus, "Owner", false).await.id;
    let other = sign_in(&pool, &bus, "Other", false).await.id;
    let levels = [Access::Hidden, Access::View, Access::Edit];
    for household in levels {
        for grant in [None, Some(Access::View), Some(Access::Edit)] {
            let collection: i64 = sqlx::query_scalar(
                "INSERT INTO collections (owner_id, name, household_access) VALUES ($1, $2, $3) RETURNING id",
            )
            .bind(owner)
            .bind(format!("{household:?} {grant:?}"))
            .bind(household)
            .fetch_one(&pool)
            .await
            .unwrap();
            if let Some(grant) = grant {
                sqlx::query("INSERT INTO collection_grants (collection_id, user_id, access) VALUES ($1, $2, $3)")
                    .bind(collection)
                    .bind(other)
                    .bind(grant)
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            bus.sharing().reload(&pool).await.unwrap();
            let sharing: Arc<Sharing> = bus.sharing().get(collection).unwrap();
            for (user, admin) in [(owner, false), (other, false), (other, true)] {
                let sql: Access = sqlx::query_scalar("SELECT access_to_collection($1, $2, $3)")
                    .bind(collection)
                    .bind(user)
                    .bind(admin)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
                assert_eq!(
                    sharing.access(user, admin),
                    sql,
                    "{household:?}, grant {grant:?}, user {user}, admin {admin}"
                );
            }
        }
    }
}
