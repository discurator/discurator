//! Mapping a Discogs account's own condition options to grades
//! (`/api/collections/{id}/discogs/condition-mapping`), what the fields say
//! of them then, and picking the option a grade is pushed as
//! (`discogs::conditions`), against a fake Discogs. `example-user`'s
//! recorded fields have their own Sleeve Condition options ("OK", "Needs
//! Cleaning", "Damaged", "Needs Replacement", "Missing"); `other-user` has
//! Discogs' defaults.

use crate::support;

use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode, header},
};
use discurator_server::{
    auth::{self, Identity, session},
    condition::SleeveCondition,
    discogs::conditions::{ConditionField, Conditions, Push, PushProblem},
    router,
    secret_key::SecretKey,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{
    Browser, EventStream, Response,
    fake_discogs::{FakeDiscogs, OTHER_TOKEN, TOKEN, USERNAME, fixture},
};

fn assert_ok(response: &Response) {
    assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
}

fn assert_error(response: &Response, status: StatusCode, code: &str) {
    assert_eq!(response.status, status, "{:?}", response.body);
    assert_eq!(response.body["code"], code, "{:?}", response.body);
}

async fn sign_in(pool: &PgPool, app: &Router, name: &str) -> Browser {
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
    let session = session::create(pool, user.id, support::SESSION_LIFETIME)
        .await
        .unwrap();
    let mut browser = Browser::new(app.clone());
    browser.cookies.insert(session::COOKIE.to_owned(), session);
    browser
}

async fn setup(pool: &PgPool) -> (FakeDiscogs, Router) {
    let fake = FakeDiscogs::start().await;
    let app = support::app_with_discogs(pool.clone(), fake.client(), Some(SecretKey::generate()));
    (fake, app)
}

async fn create_collection(browser: &mut Browser, name: &str) -> i64 {
    let response = browser
        .post("/api/collections", Some(json!({"name": name})))
        .await;
    assert_eq!(response.status, StatusCode::CREATED, "{:?}", response.body);
    response.body["id"].as_i64().unwrap()
}

async fn link(browser: &mut Browser, collection: i64, token: &str) {
    let linked = browser
        .put(
            &format!("/api/collections/{collection}/discogs"),
            json!({"token": token}),
        )
        .await;
    assert_ok(&linked);
}

async fn linked_collection(browser: &mut Browser, name: &str, token: &str) -> i64 {
    let id = create_collection(browser, name).await;
    link(browser, id, token).await;
    id
}

fn mapping_path(collection: i64) -> String {
    format!("/api/collections/{collection}/discogs/condition-mapping")
}

/// The mapping a response holds, without its revision.
fn kept(response: &Response) -> Value {
    let mut body = response.body.clone();
    body.as_object_mut().unwrap().remove("revision");
    body
}

fn etag(response: &Response) -> &str {
    response.headers[header::ETAG].to_str().unwrap()
}

async fn put_if_match(
    browser: &mut Browser,
    collection: i64,
    if_match: &str,
    mapping: Value,
) -> Response {
    let request = Request::put(mapping_path(collection))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::IF_MATCH, if_match);
    browser.send(request, Body::from(mapping.to_string())).await
}

async fn set(browser: &mut Browser, collection: i64, mapping: Value) -> Response {
    browser.put(&mapping_path(collection), mapping).await
}

/// The options of the field with `role`, each as (value, condition,
/// pushed).
async fn options(browser: &mut Browser, collection: i64, role: &str) -> Vec<(String, Value, bool)> {
    let fields = browser
        .get(&format!("/api/collections/{collection}/discogs/fields"))
        .await;
    assert_ok(&fields);
    fields.body["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|field| field["role"] == role)
        .unwrap_or_else(|| panic!("no {role} field"))["options"]
        .as_array()
        .unwrap()
        .iter()
        .map(|option| {
            (
                option["value"].as_str().unwrap().to_owned(),
                option["condition"].clone(),
                option["pushed"].as_bool().unwrap(),
            )
        })
        .collect()
}

fn text(grade: &str) -> Value {
    json!({"grade": grade, "mapped": false})
}

fn mapped(grade: Value) -> Value {
    json!({"grade": grade, "mapped": true})
}

/// "OK" and "Needs Cleaning" are VG+, pushed as "OK"; "Damaged" is G,
/// "Needs Replacement" F and "Missing" No Cover. In the order the API
/// gives a mapping: by field, then option.
fn sleeves_mapped() -> Value {
    json!({
        "options": [
            {"field_id": 2, "value": "Damaged", "grade": "G"},
            {"field_id": 2, "value": "Missing", "grade": "No Cover"},
            {"field_id": 2, "value": "Needs Cleaning", "grade": "VG+"},
            {"field_id": 2, "value": "Needs Replacement", "grade": "F"},
            {"field_id": 2, "value": "OK", "grade": "VG+"},
        ],
        "pushed": [{"field_id": 2, "grade": "VG+", "value": "OK"}],
    })
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_accounts_own_options_are_mapped(pool: PgPool) {
    let (_fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let collection = linked_collection(&mut kim, "Kim's CDs", TOKEN).await;

    // Before: the grades say what they mean, the account's own options
    // nothing.
    let media = options(&mut kim, collection, "media_condition").await;
    assert_eq!(
        media[2],
        ("Very Good Plus (VG+)".to_owned(), text("VG+"), true)
    );
    assert!(media.iter().all(|(_, _, pushed)| *pushed));
    let sleeves = options(&mut kim, collection, "sleeve_condition").await;
    assert!(
        sleeves
            .iter()
            .all(|(_, condition, pushed)| condition.is_null() && !pushed)
    );
    let empty = kim.get(&mapping_path(collection)).await;
    assert_ok(&empty);
    assert_eq!(kept(&empty), json!({"options": [], "pushed": []}));
    assert_eq!(
        (etag(&empty), &empty.body["revision"]),
        ("\"1\"", &json!(1))
    );

    let set_now = set(&mut kim, collection, sleeves_mapped()).await;
    assert_ok(&set_now);
    assert_eq!(kept(&set_now), sleeves_mapped());
    assert_eq!(
        (etag(&set_now), &set_now.body["revision"]),
        ("\"2\"", &json!(2))
    );
    assert_eq!(
        kept(&kim.get(&mapping_path(collection)).await),
        sleeves_mapped()
    );
    assert_eq!(
        options(&mut kim, collection, "sleeve_condition").await,
        [
            ("OK".to_owned(), mapped(json!("VG+")), true),
            ("Needs Cleaning".to_owned(), mapped(json!("VG+")), false),
            ("Damaged".to_owned(), mapped(json!("G")), true),
            ("Needs Replacement".to_owned(), mapped(json!("F")), true),
            ("Missing".to_owned(), mapped(json!("No Cover")), true),
        ]
    );

    // Not graded, and a grade two options mean with none picked: neither is
    // pushed.
    let unpicked = json!({"options": [
        {"field_id": 2, "value": "OK", "grade": "VG+"},
        {"field_id": 2, "value": "Needs Cleaning", "grade": "VG+"},
        {"field_id": 2, "value": "Missing", "grade": null},
    ]});
    assert_ok(&set(&mut kim, collection, unpicked).await);
    assert_eq!(
        options(&mut kim, collection, "sleeve_condition").await,
        [
            ("OK".to_owned(), mapped(json!("VG+")), false),
            ("Needs Cleaning".to_owned(), mapped(json!("VG+")), false),
            ("Damaged".to_owned(), Value::Null, false),
            ("Needs Replacement".to_owned(), Value::Null, false),
            ("Missing".to_owned(), mapped(Value::Null), true),
        ]
    );

    // Mapping nothing unmaps everything.
    assert_ok(&set(&mut kim, collection, json!({})).await);
    assert_eq!(
        kept(&kim.get(&mapping_path(collection)).await),
        json!({"options": [], "pushed": []})
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_mapping_must_fit_the_fields(pool: PgPool) {
    let (fake, app) = setup(&pool).await;
    // The recorded fields, with an option of the account's own for media
    // too.
    let mut fields = fixture("collection-fields.json");
    fields["fields"][0]["options"]
        .as_array_mut()
        .unwrap()
        .push(json!("Scratched"));
    fake.serve(&format!("/users/{USERNAME}/collection/fields"), fields);
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let collection = linked_collection(&mut kim, "Kim's CDs", TOKEN).await;
    assert_ok(&set(&mut kim, collection, sleeves_mapped()).await);

    let one = |field_id: i64, value: &str, grade: Value| json!({"options": [{"field_id": field_id, "value": value, "grade": grade}]});
    let refused = [
        (
            one(4, "CD: Digipak", json!("VG")),
            "isn't the Discogs account's",
        ),
        (one(9, "OK", json!("VG")), "isn't the Discogs account's"),
        (one(2, "Torn", json!("VG")), "has no option"),
        (one(1, "Mint (M)", json!("VG")), "says what it means"),
        (
            one(1, "Scratched", json!("Generic")),
            "a Media Condition can't be Generic",
        ),
        (one(2, "OK", json!("Excellent")), "unknown variant"),
        (
            json!({"options": [
                {"field_id": 2, "value": "OK", "grade": "VG"},
                {"field_id": 2, "value": "OK", "grade": "G"},
            ]}),
            "mapped twice",
        ),
        (
            json!({"options": [], "pushed": [{"field_id": 2, "grade": "VG+", "value": "OK"}]}),
            "doesn't mean VG+",
        ),
        (
            json!({"pushed": [{"field_id": 1, "grade": "VG", "value": "Mint (M)"}]}),
            "doesn't mean VG",
        ),
        (json!({"options": [], "extra": true}), "unknown field"),
    ];
    for (body, message) in refused {
        let response = set(&mut kim, collection, body.clone()).await;
        assert_error(&response, StatusCode::BAD_REQUEST, "bad_request");
        let said = response.body["message"].as_str().unwrap();
        assert!(said.contains(message), "{body}: {said}");
    }
    // Nothing refused changed the mapping.
    assert_eq!(
        kept(&kim.get(&mapping_path(collection)).await),
        sleeves_mapped()
    );
    // A Media Condition option of the account's own can mean a disc's grade.
    let scratched = set(&mut kim, collection, one(1, " Scratched", json!("G"))).await;
    assert_ok(&scratched);
    assert_eq!(scratched.body["options"][0]["value"], "Scratched");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn changed_options_drop_their_mapping(pool: PgPool) {
    let (fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let collection = linked_collection(&mut kim, "Kim's CDs", TOKEN).await;
    assert_ok(&set(&mut kim, collection, sleeves_mapped()).await);

    // The account renames "OK", gives "Damaged" a grade of its own, drops
    // "Needs Replacement" and adds "Worn".
    let mut fields = fixture("collection-fields.json");
    fields["fields"][1]["options"] =
        json!(["Fine", "Needs Cleaning", "Damaged (G)", "Missing", "Worn"]);
    fake.serve(&format!("/users/{USERNAME}/collection/fields"), fields);
    let refreshed = kim
        .post(
            &format!("/api/collections/{collection}/discogs/refresh"),
            None,
        )
        .await;
    assert_ok(&refreshed);

    // The pick of "OK" went with it; "Needs Cleaning" is the only VG+ now.
    assert_eq!(
        kept(&kim.get(&mapping_path(collection)).await),
        json!({
            "options": [
                {"field_id": 2, "value": "Missing", "grade": "No Cover"},
                {"field_id": 2, "value": "Needs Cleaning", "grade": "VG+"},
            ],
            "pushed": [],
        })
    );
    assert_eq!(
        options(&mut kim, collection, "sleeve_condition").await,
        [
            ("Fine".to_owned(), Value::Null, false),
            ("Needs Cleaning".to_owned(), mapped(json!("VG+")), true),
            ("Damaged (G)".to_owned(), text("G"), true),
            ("Missing".to_owned(), mapped(json!("No Cover")), true),
            ("Worn".to_owned(), Value::Null, false),
        ]
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_mapping_goes_with_the_account(pool: PgPool) {
    let (_fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let collection = linked_collection(&mut kim, "Kim's CDs", TOKEN).await;
    assert_ok(&set(&mut kim, collection, sleeves_mapped()).await);

    // Linking the same account again keeps it.
    link(&mut kim, collection, TOKEN).await;
    assert_eq!(
        kept(&kim.get(&mapping_path(collection)).await),
        sleeves_mapped()
    );

    // Another account's options are other options.
    link(&mut kim, collection, OTHER_TOKEN).await;
    assert_eq!(
        kept(&kim.get(&mapping_path(collection)).await),
        json!({"options": [], "pushed": []})
    );

    // Unlinked, there is none.
    link(&mut kim, collection, TOKEN).await;
    assert_ok(&set(&mut kim, collection, sleeves_mapped()).await);
    kim.delete(&format!("/api/collections/{collection}/discogs"))
        .await;
    for response in [
        kim.get(&mapping_path(collection)).await,
        set(&mut kim, collection, sleeves_mapped()).await,
    ] {
        assert_error(&response, StatusCode::CONFLICT, "conflict");
    }
    let rows: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM discogs_condition_mappings) \
         + (SELECT count(*) FROM discogs_condition_pushes)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(rows, 0);

    for response in [
        kim.get(&mapping_path(999_999)).await,
        set(&mut kim, 999_999, json!({})).await,
    ] {
        assert_error(&response, StatusCode::NOT_FOUND, "not_found");
    }
    let mut anonymous = Browser::new(app.clone());
    assert_error(
        &anonymous.get(&mapping_path(collection)).await,
        StatusCode::UNAUTHORIZED,
        "unauthenticated",
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn mapping_publishes_collection_changed(pool: PgPool) {
    let fake = FakeDiscogs::start().await;
    let state =
        support::state_with_discogs(pool.clone(), fake.client(), Some(SecretKey::generate()));
    let app = router(state);
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let collection = linked_collection(&mut kim, "Kim's CDs", TOKEN).await;
    let cookie = format!("{}={}", session::COOKIE, kim.cookies[session::COOKIE]);
    let mut events = EventStream::open(&app, &cookie, None).await;
    events.next().await;

    assert_ok(&set(&mut kim, collection, sleeves_mapped()).await);
    let (_, data) = events.next_event().await;
    assert_eq!(
        data,
        json!({"type": "collection_changed", "collection_id": collection})
    );
    assert!(events.is_quiet().await);
}

/// What #41 calls to push a Copy's conditions.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn grades_are_pushed_as_one_option(pool: PgPool) {
    use ConditionField::{Media, Sleeve};
    use SleeveCondition::*;
    let (_fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let collection = linked_collection(&mut kim, "Kim's CDs", TOKEN).await;
    let load = || {
        let pool = pool.clone();
        async move {
            let mut conn = pool.acquire().await.unwrap();
            Conditions::load(&mut conn, collection).await.unwrap()
        }
    };

    // Unmapped, the account's own options mean nothing, so no sleeve grade
    // can be pushed; media grades can.
    let conditions = load().await;
    assert_eq!(
        conditions.option_for_grade(Sleeve, Some(VeryGood), Some("OK")),
        Err(PushProblem::NoOption {
            field: "Sleeve Condition".to_owned(),
            grade: Some(VeryGood),
        })
    );
    assert_eq!(
        conditions.option_for_grade(Media, Some(NearMint), Some("Mint (M)")),
        Ok(Push::Set {
            field_id: 1,
            option: "Near Mint (NM or M-)"
        })
    );
    assert_eq!(
        conditions.option_for_grade(Media, Some(Mint), Some("Mint (M)")),
        Ok(Push::Keep)
    );

    assert_ok(&set(&mut kim, collection, sleeves_mapped()).await);
    let conditions = load().await;
    assert_eq!(
        conditions.option_for_grade(Sleeve, Some(VeryGoodPlus), Some("Damaged")),
        Ok(Push::Set {
            field_id: 2,
            option: "OK"
        })
    );
    assert_eq!(
        conditions.option_for_grade(Sleeve, Some(VeryGoodPlus), Some("Needs Cleaning")),
        Ok(Push::Keep)
    );
    assert_eq!(
        conditions.option_for_grade(Sleeve, Some(NoCover), None),
        Ok(Push::Set {
            field_id: 2,
            option: "Missing"
        })
    );
    let problem = conditions
        .option_for_grade(Sleeve, Some(NearMint), Some("OK"))
        .unwrap_err();
    assert_eq!(
        problem.to_string(),
        "none of the Discogs account's Sleeve Condition options means NM: map one of its own \
         options to it"
    );
    // The account has no "Not Graded" for sleeves: a Copy not graded can't
    // be pushed as one, unless the item has nothing there either.
    assert!(
        conditions
            .option_for_grade(Sleeve, None, Some("OK"))
            .is_err()
    );
    assert_eq!(
        conditions.option_for_grade(Sleeve, None, None),
        Ok(Push::Keep)
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_mapping_saved_from_an_older_revision_is_refused(pool: PgPool) {
    let (_fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let collection = linked_collection(&mut kim, "Kim's CDs", TOKEN).await;
    let damaged =
        json!({"options": [{"field_id": 2, "value": "Damaged", "grade": "F"}], "pushed": []});

    // Two editors open the mapping at revision 1; the first one's save goes
    // through, and the second one's is refused, changing nothing (#283).
    let mine = put_if_match(&mut kim, collection, "\"1\"", sleeves_mapped()).await;
    assert_ok(&mine);
    assert_eq!(etag(&mine), "\"2\"");
    let theirs = put_if_match(&mut kim, collection, "\"1\"", damaged.clone()).await;
    assert_error(
        &theirs,
        StatusCode::PRECONDITION_FAILED,
        "precondition_failed",
    );
    assert_eq!(
        kept(&kim.get(&mapping_path(collection)).await),
        sleeves_mapped()
    );

    // From the revision it is at now, or without `If-Match`, it saves.
    let again = put_if_match(&mut kim, collection, "\"2\"", damaged.clone()).await;
    assert_ok(&again);
    assert_eq!(again.body["revision"], 3);
    assert_ok(&set(&mut kim, collection, sleeves_mapped()).await);
}
