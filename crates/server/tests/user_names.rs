//! A User's username, given wherever the API gives their name (#1427), so that
//! a client can name them by either.

use crate::access::{assert_status, created, id, shared, sign_in};
use crate::support::{Browser, give_username, newest_change_set};
use crate::user_groups::{group, hidden};

use axum::http::StatusCode;
use discurator_server::events::Bus;
use serde_json::{Value, json};
use sqlx::PgPool;

/// The User called `name` in a list of them.
fn called<'a>(users: &'a Value, name: &str) -> &'a Value {
    users
        .as_array()
        .unwrap()
        .iter()
        .find(|user| user["name"] == name)
        .unwrap_or_else(|| panic!("no {name} in {users}"))
}

async fn read(browser: &mut Browser, uri: &str) -> Value {
    let response = browser.get(uri).await;
    assert_status(&response, StatusCode::OK);
    response.body
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_username_comes_beside_the_name(pool: PgPool) {
    let bus = Bus::default();
    let (mut house, mut admin) = hidden(&pool, &bus).await;
    for (name, username) in [("Kim", "kim"), ("Sam", "sam.s"), ("Robin", "robin")] {
        give_username(&pool, name, username).await;
    }
    // Alex signs in through the identity provider alone, so has none.
    let collection = house.ids.collection;
    let family = group(&mut admin.browser, "Family", &[house.sam.id, house.alex.id]).await;
    let sharing = shared(
        &mut house.kim.browser,
        collection,
        json!({
            "household_access": "hidden",
            "grants": [
                {"user_id": house.sam.id, "access": "view"},
                {"user_id": house.alex.id, "access": "edit"},
            ],
            "user_group_grants": [{"user_group_id": family, "access": "view"}],
        }),
    )
    .await;
    let kim = json!({"id": house.kim.id, "name": "Kim", "username": "kim"});

    // Who owns a Collection, and who it is shared with.
    assert_eq!(sharing["grants"][0]["user"]["username"], Value::Null);
    assert_eq!(sharing["grants"][1]["user"]["username"], "sam.s");
    let sam = &mut house.sam.browser;
    let page = read(sam, &format!("/api/collections/{collection}")).await;
    assert_eq!(page["owner"], kim);
    assert_eq!(read(sam, "/api/collections").await[0]["owner"], kim);

    // Who is in a User group, and whose Collections it can see.
    for of in [
        read(sam, &format!("/api/user-groups/{family}")).await,
        read(sam, "/api/user-groups").await[0].clone(),
    ] {
        assert_eq!(called(&of["members"], "Sam")["username"], "sam.s");
        assert_eq!(called(&of["members"], "Alex")["username"], Value::Null);
        assert_eq!(of["collections"][0]["owner"], kim);
    }

    // Every User, and the Administrators.
    let users = read(sam, "/api/users").await;
    assert_eq!(called(&users, "Kim")["username"], "kim");
    assert_eq!(called(&users, "Alex")["username"], Value::Null);
    let admins = read(sam, "/api/admins").await;
    assert_eq!(called(&admins, "Robin")["username"], "robin");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_change_has_its_users_username_as_long_as_they_are_there(pool: PgPool) {
    let bus = Bus::default();
    let mut admin = sign_in(&pool, &bus, "Robin", true).await;
    let mut kim = sign_in(&pool, &bus, "Kim", false).await;
    let artist = created(
        kim.browser
            .post("/api/artists", Some(json!({"name": {"original": "A"}})))
            .await,
    )
    .await;
    assert!(id(&artist) > 0);
    let set = newest_change_set(&mut kim.browser).await;
    let one = format!("/api/change-sets/{set}");
    let user = |set: &Value| set["user"].clone();

    let before = read(&mut kim.browser, &one).await;
    assert_eq!(user(&before)["username"], Value::Null);
    // What they sign in with now, also on what they did before.
    give_username(&pool, "Kim", "kim").await;
    let named = json!({"id": kim.id, "name": "Kim", "username": "kim", "removed": false});
    assert_eq!(user(&read(&mut kim.browser, &one).await), named);
    let list = read(&mut admin.browser, "/api/change-sets").await;
    assert_eq!(user(&list["change_sets"][0]), named);

    // Their name stays with the change, and the username goes with them.
    let gone = admin
        .browser
        .delete(&format!("/api/users/{}", kim.id))
        .await;
    assert!(gone.status.is_success(), "{:?}", gone.body);
    assert_eq!(
        user(&read(&mut admin.browser, &one).await),
        json!({"id": null, "name": "Kim", "username": null, "removed": true})
    );
}
