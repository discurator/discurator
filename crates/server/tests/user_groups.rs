//! User groups (#1334, ADR 0023): who may make and change them, and what
//! their grants on a Collection give, in every route, in open event streams,
//! and in the edit history.

use crate::access::{
    Household, Signed, app, assert_status, created, edits, household, id, ids, sees, share, shared,
    sign_in,
};
use crate::copies::{lined_up, until_waiting};
use crate::support::{Browser, EventStream, change_sets_since, newest_change_set};

use std::sync::Arc;

use axum::http::StatusCode;
use discurator_server::{
    access::{Access, Sharing},
    events::Bus,
    user_groups,
};
use serde_json::{Value, json};
use sqlx::PgPool;

/// A User group called `name` with `members` in it, made by `admin`.
pub(crate) async fn group(admin: &mut Browser, name: &str, members: &[i64]) -> i64 {
    let made = id(&created(
        admin
            .post("/api/user-groups", Some(json!({"name": name})))
            .await,
    )
    .await);
    for member in members {
        let added = admin
            .put(
                &format!("/api/user-groups/{made}/members/{member}"),
                json!({}),
            )
            .await;
        assert_status(&added, StatusCode::OK);
    }
    made
}

pub(crate) async fn add(admin: &mut Browser, group: i64, member: i64) {
    let added = admin
        .put(
            &format!("/api/user-groups/{group}/members/{member}"),
            json!({}),
        )
        .await;
    assert_status(&added, StatusCode::OK);
}

pub(crate) async fn remove(admin: &mut Browser, group: i64, member: i64) {
    let removed = admin
        .delete(&format!("/api/user-groups/{group}/members/{member}"))
        .await;
    assert_status(&removed, StatusCode::OK);
}

/// The household, its Collection hidden, and an Administrator.
pub(crate) async fn hidden(pool: &PgPool, bus: &Bus) -> (Household, Signed) {
    bus.sharing().reload(pool).await.unwrap();
    let mut house = household(pool, bus).await;
    let admin = sign_in(pool, bus, "Robin", true).await;
    shared(
        &mut house.kim.browser,
        house.ids.collection,
        json!({"household_access": "hidden"}),
    )
    .await;
    (house, admin)
}

/// The Collection's sharing with one grant, to the User group `group`.
pub(crate) fn granted(group: i64, access: &str) -> Value {
    json!({
        "household_access": "hidden",
        "user_group_grants": [{"user_group_id": group, "access": access}],
    })
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_admin_makes_changes_and_deletes_user_groups(pool: PgPool) {
    let bus = Bus::default();
    let mut admin = sign_in(&pool, &bus, "Robin", true).await;
    let mut sam = sign_in(&pool, &bus, "Sam", false).await;
    let alex = sign_in(&pool, &bus, "Alex", false).await;

    let family = created(
        admin
            .browser
            .post("/api/user-groups", Some(json!({"name": "  Family "})))
            .await,
    )
    .await;
    assert_eq!(family["name"], "Family");
    assert_eq!(family["members"], json!([]));
    assert_eq!(family["collections"], json!([]));
    let uri = format!("/api/user-groups/{}", id(&family));

    // Unique ignoring case, and not empty.
    for (name, status) in [
        ("FAMILY", StatusCode::CONFLICT),
        (" ", StatusCode::BAD_REQUEST),
        ("a\nb", StatusCode::BAD_REQUEST),
    ] {
        let refused = admin
            .browser
            .post("/api/user-groups", Some(json!({"name": name})))
            .await;
        assert_status(&refused, status);
    }
    let friends = group(&mut admin.browser, "Friends", &[]).await;
    let taken = admin
        .browser
        .patch(
            &format!("/api/user-groups/{friends}"),
            json!({"name": "family"}),
        )
        .await;
    assert_status(&taken, StatusCode::CONFLICT);
    // Its own name in another case is fine, and no field changes nothing.
    let renamed = admin.browser.patch(&uri, json!({"name": "family"})).await;
    assert_status(&renamed, StatusCode::OK);
    assert_eq!(renamed.body["name"], "family");
    let same = admin.browser.patch(&uri, json!({})).await;
    assert_eq!(same.body["name"], "family");

    // Members, by name, each once however often they are added.
    add(&mut admin.browser, id(&family), sam.id).await;
    add(&mut admin.browser, id(&family), alex.id).await;
    add(&mut admin.browser, id(&family), sam.id).await;
    let members = json!([
        {"id": alex.id, "name": "Alex", "username": null, "by_hand": true, "from_provider": false},
        {"id": sam.id, "name": "Sam", "username": null, "by_hand": true, "from_provider": false},
    ]);
    // Everyone sees the groups, and who is in them.
    let seen = sam.browser.get(&uri).await;
    assert_status(&seen, StatusCode::OK);
    assert_eq!(seen.body["members"], members);
    let list = sam.browser.get("/api/user-groups").await.body;
    assert_eq!(list[0]["members"], members);
    assert_eq!(list[1]["name"], "Friends");

    // Someone who isn't in it, or isn't there at all.
    remove(&mut admin.browser, id(&family), admin.id).await;
    for (method, uri) in [
        ("put", format!("{uri}/members/999999")),
        ("put", format!("/api/user-groups/999999/members/{}", sam.id)),
        (
            "delete",
            format!("/api/user-groups/999999/members/{}", sam.id),
        ),
        ("delete", "/api/user-groups/999999".to_owned()),
        ("patch", "/api/user-groups/999999".to_owned()),
    ] {
        let response = match method {
            "put" => admin.browser.put(&uri, json!({})).await,
            "patch" => admin.browser.patch(&uri, json!({"name": "x"})).await,
            _ => admin.browser.delete(&uri).await,
        };
        assert_status(&response, StatusCode::NOT_FOUND);
    }

    // Nobody else changes them.
    for refused in [
        sam.browser
            .post("/api/user-groups", Some(json!({"name": "Mine"})))
            .await,
        sam.browser.patch(&uri, json!({"name": "Mine"})).await,
        sam.browser
            .put(&format!("{uri}/members/{}", sam.id), json!({}))
            .await,
        sam.browser
            .delete(&format!("{uri}/members/{}", alex.id))
            .await,
        sam.browser.delete(&uri).await,
    ] {
        assert_status(&refused, StatusCode::FORBIDDEN);
    }
    assert_eq!(sam.browser.get(&uri).await.body["members"], members);

    let gone = admin.browser.delete(&uri).await;
    assert_status(&gone, StatusCode::NO_CONTENT);
    assert_status(&sam.browser.get(&uri).await, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_user_groups_grant_gives_its_members_access_until_they_leave(pool: PgPool) {
    let bus = Bus::default();
    let (mut house, mut admin) = hidden(&pool, &bus).await;
    let family = group(&mut admin.browser, "Family", &[house.sam.id]).await;
    let sharing = shared(
        &mut house.kim.browser,
        house.ids.collection,
        granted(family, "view"),
    )
    .await;
    assert_eq!(
        sharing["user_group_grants"],
        json!([{"user_group": {"id": family, "name": "Family"}, "access": "view"}])
    );
    assert_eq!(sharing["grants"], json!([]));

    // Sam is in it and Alex isn't.
    assert!(sees(&mut house.sam.browser, house.ids).await);
    assert_eq!(
        edits(&mut house.sam.browser, house.ids).await,
        StatusCode::FORBIDDEN
    );
    assert!(!sees(&mut house.alex.browser, house.ids).await);
    // The group says so only to those who may see the Collection.
    let uri = format!("/api/user-groups/{family}");
    let of = json!([{
        "id": house.ids.collection,
        "name": "Kim's CDs",
        "owner": {"id": house.kim.id, "name": "Kim", "username": null},
    }]);
    assert_eq!(admin.browser.get(&uri).await.body["collections"], of);
    assert_eq!(house.sam.browser.get(&uri).await.body["collections"], of);
    assert_eq!(
        house.alex.browser.get(&uri).await.body["collections"],
        json!([])
    );
    assert_eq!(
        house.alex.browser.get("/api/user-groups").await.body[0]["collections"],
        json!([])
    );

    // Another group gives more, and the highest counts; an own grant too.
    let editors = group(&mut admin.browser, "Editors", &[house.sam.id]).await;
    shared(
        &mut house.kim.browser,
        house.ids.collection,
        json!({
            "household_access": "hidden",
            "grants": [{"user_id": house.alex.id, "access": "view"}],
            "user_group_grants": [
                {"user_group_id": family, "access": "view"},
                {"user_group_id": editors, "access": "edit"},
            ],
        }),
    )
    .await;
    assert_eq!(
        edits(&mut house.sam.browser, house.ids).await,
        StatusCode::OK
    );
    assert_eq!(
        edits(&mut house.alex.browser, house.ids).await,
        StatusCode::FORBIDDEN
    );
    add(&mut admin.browser, editors, house.alex.id).await;
    assert_eq!(
        edits(&mut house.alex.browser, house.ids).await,
        StatusCode::OK
    );
    // It doesn't let them share it.
    let reshare = share(
        &mut house.sam.browser,
        house.ids.collection,
        json!({"household_access": "edit"}),
    )
    .await;
    assert_status(&reshare, StatusCode::FORBIDDEN);

    // Taken out of one, Sam has what the other gives; out of both, nothing.
    remove(&mut admin.browser, editors, house.sam.id).await;
    assert_eq!(
        edits(&mut house.sam.browser, house.ids).await,
        StatusCode::FORBIDDEN
    );
    remove(&mut admin.browser, family, house.sam.id).await;
    assert!(!sees(&mut house.sam.browser, house.ids).await);
    // A deleted group gives nothing, and Alex keeps their own grant.
    let gone = admin
        .browser
        .delete(&format!("/api/user-groups/{editors}"))
        .await;
    assert_status(&gone, StatusCode::NO_CONTENT);
    assert_eq!(
        edits(&mut house.alex.browser, house.ids).await,
        StatusCode::FORBIDDEN
    );
}

/// An older client reads the sharing without knowing of User groups, and
/// writes back what it knows.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_client_that_doesnt_know_of_user_groups_keeps_their_grants(pool: PgPool) {
    let bus = Bus::default();
    let (mut house, mut admin) = hidden(&pool, &bus).await;
    let family = group(&mut admin.browser, "Family", &[house.sam.id]).await;
    let collection = house.ids.collection;
    let kept = shared(
        &mut house.kim.browser,
        collection,
        granted(family, "edit"),
    )
    .await["user_group_grants"]
        .clone();

    for body in [
        json!({"household_access": "view", "grants": [{"user_id": house.alex.id, "access": "view"}]}),
        json!({"household_access": "hidden", "grants": []}),
        json!({"household_access": "hidden"}),
        json!({"household_access": "hidden", "user_group_grants": null}),
    ] {
        let sharing = shared(&mut house.kim.browser, collection, body).await;
        assert_eq!(sharing["user_group_grants"], kept);
        assert_eq!(
            edits(&mut house.sam.browser, house.ids).await,
            StatusCode::OK
        );
    }
    // Renaming it, or giving it away, keeps them too.
    let renamed = house
        .kim
        .browser
        .put(
            &format!("/api/collections/{collection}"),
            json!({"name": "Discs", "owner_id": house.alex.id}),
        )
        .await;
    assert_status(&renamed, StatusCode::OK);
    assert!(sees(&mut house.sam.browser, house.ids).await);

    // One that knows takes them away.
    let sharing = shared(
        &mut house.alex.browser,
        collection,
        json!({"household_access": "hidden", "user_group_grants": []}),
    )
    .await;
    assert_eq!(sharing["user_group_grants"], json!([]));
    assert!(!sees(&mut house.sam.browser, house.ids).await);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn grants_that_mean_nothing_are_refused(pool: PgPool) {
    let bus = Bus::default();
    let (mut house, mut admin) = hidden(&pool, &bus).await;
    let family = group(&mut admin.browser, "Family", &[house.sam.id]).await;
    shared(
        &mut house.kim.browser,
        house.ids.collection,
        granted(family, "view"),
    )
    .await;
    for (grants, needle) in [
        (
            json!([{"user_group_id": family, "access": "hidden"}]),
            "a Grant",
        ),
        (
            json!([
                {"user_group_id": family, "access": "view"},
                {"user_group_id": family, "access": "edit"},
            ]),
            "twice",
        ),
        (
            json!([{"user_group_id": 999_999, "access": "view"}]),
            "doesn't exist",
        ),
    ] {
        let refused = share(
            &mut house.kim.browser,
            house.ids.collection,
            json!({"household_access": "edit", "user_group_grants": grants}),
        )
        .await;
        assert_status(&refused, StatusCode::BAD_REQUEST);
        let message = refused.body["message"].as_str().unwrap();
        assert!(message.contains(needle), "{message}");
    }
    // Nothing of it was done.
    assert!(sees(&mut house.sam.browser, house.ids).await);
    assert!(!sees(&mut house.alex.browser, house.ids).await);
}

/// `access_to_collection` in SQL and `Sharing::access` in Rust answer the
/// same for every combination of the household level, an own grant and two
/// User groups' grants, for someone in neither group, either or both, by
/// hand, through the identity provider or both; and what they answer is the
/// highest of those that apply.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_database_and_the_directory_agree(pool: PgPool) {
    let bus = Bus::default();
    let owner = sign_in(&pool, &bus, "Owner", false).await.id;
    let mut admin = sign_in(&pool, &bus, "Robin", true).await;
    let mut others = Vec::new();
    for name in ["Neither", "First", "Second", "Both"] {
        others.push(sign_in(&pool, &bus, name, false).await.id);
    }
    let first = group(&mut admin.browser, "First", &[others[1], others[3]]).await;
    let second = group(&mut admin.browser, "Second", &[others[2], others[3]]).await;
    // One nobody is in, and one nothing is granted.
    let empty = group(&mut admin.browser, "Empty", &[]).await;
    group(&mut admin.browser, "Idle", &others).await;

    let grants = [None, Some(Access::View), Some(Access::Edit)];
    // Each Collection, with its household level and its grants: everyone's
    // own, the first group's and the second's.
    let mut collections = Vec::new();
    for household in [Access::Hidden, Access::View, Access::Edit] {
        for own in grants {
            for of_first in grants {
                for of_second in grants {
                    let collection: i64 = sqlx::query_scalar(
                        "INSERT INTO collections (owner_id, name, household_access)
                         VALUES ($1, $2, $3) RETURNING id",
                    )
                    .bind(owner)
                    .bind(format!("{household:?} {own:?} {of_first:?} {of_second:?}"))
                    .bind(household)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
                    if let Some(own) = own {
                        sqlx::query(
                            "INSERT INTO collection_grants (collection_id, user_id, access)
                             SELECT $1, unnest($2::bigint[]), $3",
                        )
                        .bind(collection)
                        .bind(&others)
                        .bind(own)
                        .execute(&pool)
                        .await
                        .unwrap();
                    }
                    let of_empty = Some(Access::Edit);
                    for (group, access) in
                        [(first, of_first), (second, of_second), (empty, of_empty)]
                    {
                        if let Some(access) = access {
                            sqlx::query(
                                "INSERT INTO collection_user_group_grants
                                     (collection_id, user_group_id, access)
                                 VALUES ($1, $2, $3)",
                            )
                            .bind(collection)
                            .bind(group)
                            .bind(access)
                            .execute(&pool)
                            .await
                            .unwrap();
                        }
                    }
                    collections.push((collection, household, own, of_first, of_second));
                }
            }
        }
    }
    assert_eq!(collections.len(), 81);

    // As they are, then with the first group's members swapped, then with
    // some of them from the provider, then with that turned off, then with
    // the second group gone.
    let mut in_first = vec![others[1], others[3]];
    let mut in_second = vec![others[2], others[3]];
    for round in 0..5 {
        if round == 1 {
            remove(&mut admin.browser, first, others[1]).await;
            add(&mut admin.browser, first, others[0]).await;
            in_first = vec![others[0], others[3]];
        }
        if round == 2 {
            // The last is in it by hand too.
            sqlx::query("UPDATE users SET provider_groups = '{x,family}' WHERE id = ANY ($1)")
                .bind(&others[1..])
                .execute(&pool)
                .await
                .unwrap();
            let named = admin
                .browser
                .patch(
                    &format!("/api/user-groups/{first}"),
                    json!({"provider_group": "family"}),
                )
                .await;
            assert_status(&named, StatusCode::OK);
            user_groups::set_provider(&pool, Some("https://idp.example.test"))
                .await
                .unwrap();
            in_first = others.clone();
        }
        if round == 3 {
            user_groups::set_provider(&pool, None).await.unwrap();
            in_first = vec![others[0], others[3]];
        }
        if round == 4 {
            let gone = admin
                .browser
                .delete(&format!("/api/user-groups/{second}"))
                .await;
            assert_status(&gone, StatusCode::NO_CONTENT);
            in_second.clear();
        }
        bus.sharing().reload(&pool).await.unwrap();
        for (collection, household, own, of_first, of_second) in &collections {
            let sharing: Arc<Sharing> = bus.sharing().get(*collection).unwrap();
            let viewers = others
                .iter()
                .map(|user| (*user, false))
                .chain([(owner, false), (others[0], true)]);
            for (user, is_admin) in viewers {
                let expected = if user == owner || is_admin {
                    Access::Edit
                } else {
                    [
                        *own,
                        of_first.filter(|_| in_first.contains(&user)),
                        of_second.filter(|_| in_second.contains(&user)),
                    ]
                    .into_iter()
                    .flatten()
                    .fold(*household, Ord::max)
                };
                let sql: Access = sqlx::query_scalar("SELECT access_to_collection($1, $2, $3)")
                    .bind(collection)
                    .bind(user)
                    .bind(is_admin)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
                let what = format!(
                    "round {round}, household {household:?}, own {own:?}, groups {of_first:?} \
                     and {of_second:?}, User {user}, Administrator {is_admin}"
                );
                assert_eq!(sql, expected, "SQL: {what}");
                assert_eq!(sharing.access(user, is_admin), expected, "Rust: {what}");
            }
        }
    }
}

/// Read `stream`'s next event, which is of `kind` about the Collection.
pub(crate) async fn hears(stream: &mut EventStream, kind: &str, collection: i64) -> String {
    let (at, event) = stream.next_event().await;
    assert_eq!(event["type"], kind, "{event}");
    assert_eq!(event["collection_id"], collection, "{event}");
    at
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_open_stream_follows_who_is_in_a_user_group(pool: PgPool) {
    let bus = Bus::default();
    let (mut house, mut admin) = hidden(&pool, &bus).await;
    let collection = house.ids.collection;
    let family = group(&mut admin.browser, "Family", &[]).await;
    shared(&mut house.kim.browser, collection, granted(family, "view")).await;
    let app = app(&pool, &bus);
    let mut sams = EventStream::open(&app, &house.sam.cookie, None).await;
    let mut alexs = EventStream::open(&app, &house.alex.cookie, None).await;
    sams.next().await;
    alexs.next().await;
    let changed = json!({"type": "user_group_changed", "user_group_id": family});

    // Nothing about it reaches Sam before they are in the group.
    edits(&mut house.kim.browser, house.ids).await;
    assert!(sams.is_quiet().await);

    // Added, Sam's stream says the Collection is there, and what happens in
    // it from then on.
    add(&mut admin.browser, family, house.sam.id).await;
    assert_eq!(sams.next_event().await.1, changed);
    hears(&mut sams, "collection_changed", collection).await;
    edits(&mut house.kim.browser, house.ids).await;
    hears(&mut sams, "copy_changed", collection).await;
    // Adding them again tells nobody anything.
    add(&mut admin.browser, family, house.sam.id).await;
    assert!(sams.is_quiet().await);

    // Taken out, it says so once, and then nothing more, though it never
    // closed; nor does one that resumes from there.
    remove(&mut admin.browser, family, house.sam.id).await;
    assert_eq!(sams.next_event().await.1, changed);
    let last = hears(&mut sams, "collection_changed", collection).await;
    edits(&mut house.kim.browser, house.ids).await;
    assert!(sams.is_quiet().await);
    let mut resumed = EventStream::open(&app, &house.sam.cookie, Some(&last)).await;
    resumed.next().await;
    assert!(resumed.is_quiet().await);

    // A deleted group likewise.
    add(&mut admin.browser, family, house.sam.id).await;
    assert_eq!(sams.next_event().await.1, changed);
    hears(&mut sams, "collection_changed", collection).await;
    let gone = admin
        .browser
        .delete(&format!("/api/user-groups/{family}"))
        .await;
    assert_status(&gone, StatusCode::NO_CONTENT);
    assert_eq!(
        sams.next_event().await.1,
        json!({"type": "user_group_deleted", "user_group_id": family})
    );
    hears(&mut sams, "collection_changed", collection).await;
    edits(&mut house.kim.browser, house.ids).await;
    assert!(sams.is_quiet().await);

    // Alex, who was never in it, heard only of the group.
    for _ in 0..3 {
        assert_eq!(alexs.next_event().await.1, changed);
    }
    assert_eq!(alexs.next_event().await.1["type"], "user_group_deleted");
    assert!(alexs.is_quiet().await);
}

/// An Administrator's browser that goes away while someone is being taken out:
/// the event bus learns of it all the same.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_stream_loses_access_even_if_the_admins_client_goes_away(pool: PgPool) {
    let bus = Bus::default();
    let (mut house, mut admin) = hidden(&pool, &bus).await;
    let family = group(&mut admin.browser, "Family", &[house.sam.id]).await;
    shared(
        &mut house.kim.browser,
        house.ids.collection,
        granted(family, "view"),
    )
    .await;
    let mut sams = EventStream::open(&app(&pool, &bus), &house.sam.cookie, None).await;
    sams.next().await;

    // Another transaction holds the membership, so the removal waits.
    let mut held = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM user_group_members WHERE user_group_id = $1 FOR UPDATE")
        .bind(family)
        .execute(&mut *held)
        .await
        .unwrap();
    let uri = format!("/api/user-groups/{family}/members/{}", house.sam.id);
    let asked = tokio::spawn(async move { admin.browser.delete(&uri).await });
    until_waiting(&pool, 1).await;
    asked.abort();
    assert!(asked.await.is_err_and(|error| error.is_cancelled()));
    held.commit().await.unwrap();

    assert_eq!(sams.next_event().await.1["type"], "user_group_changed");
    hears(&mut sams, "collection_changed", house.ids.collection).await;
    edits(&mut house.kim.browser, house.ids).await;
    assert!(sams.is_quiet().await);
    assert!(!sees(&mut house.sam.browser, house.ids).await);
}

/// Sharing a Collection with a group, and deleting the group, lined up so
/// that each would hold what the other waits for if they locked the two in
/// different orders.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn granting_and_deleting_a_user_group_dont_deadlock(pool: PgPool) {
    let bus = Bus::default();
    let (mut house, mut admin) = hidden(&pool, &bus).await;
    let family = group(&mut admin.browser, "Family", &[house.sam.id]).await;
    let collection = house.ids.collection;
    shared(&mut house.kim.browser, collection, granted(family, "view")).await;
    let mut kims = Browser::new(app(&pool, &bus));
    kims.cookies = house.kim.browser.cookies.clone();
    let (granted, deleted) = lined_up(
        &pool,
        (
            "SELECT 1 FROM collections WHERE id = $1 FOR UPDATE",
            collection,
        ),
        async move { share(&mut kims, collection, granted(family, "edit")).await },
        async move {
            admin
                .browser
                .delete(&format!("/api/user-groups/{family}"))
                .await
        },
    )
    .await;
    assert_status(&granted, StatusCode::OK);
    assert_status(&deleted, StatusCode::NO_CONTENT);
    assert!(!sees(&mut house.sam.browser, house.ids).await);
}

/// The fields of `set`'s one Change, by name, each as `[old, new, name]`.
fn changed(set: &Value) -> serde_json::Map<String, Value> {
    assert_eq!(set["changes"].as_array().unwrap().len(), 1, "{set}");
    set["changes"][0]["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|field| {
            (
                field["field"].as_str().unwrap().to_owned(),
                json!([field["old"], field["new"], field["name"]]),
            )
        })
        .collect()
}

/// The Change sets since `since`, newest first, as `browser`'s User sees
/// them, of which there is one.
async fn only_set_since(browser: &mut Browser, since: i64) -> Value {
    let mut sets = change_sets_since(browser, since).await;
    assert_eq!(sets.len(), 1, "{sets:?}");
    sets.remove(0)
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_history_names_user_groups_and_undoes_their_grants(pool: PgPool) {
    let bus = Bus::default();
    let (mut house, mut admin) = hidden(&pool, &bus).await;
    let family = group(&mut admin.browser, "Family", &[house.sam.id]).await;
    let friends = group(&mut admin.browser, "Friends", &[house.alex.id]).await;
    let collection = house.ids.collection;
    let kim = &mut house.kim.browser;
    let of_family = format!("user_group_grant:{family}");
    let of_friends = format!("user_group_grant:{friends}");

    let since = newest_change_set(kim).await;
    shared(kim, collection, granted(family, "view")).await;
    let given = only_set_since(kim, since).await;
    assert_eq!(
        Value::Object(changed(&given)),
        json!({&of_family: [null, "view", "Family"]})
    );

    // Renaming the group changes no Collection, and its past keeps the name
    // it had.
    let renamed = admin
        .browser
        .patch(
            &format!("/api/user-groups/{family}"),
            json!({"name": "Household"}),
        )
        .await;
    assert_status(&renamed, StatusCode::OK);
    assert_eq!(only_set_since(kim, since).await, given);

    // Undone and undone again: taken away, and given back. The group's
    // others stay.
    shared(
        kim,
        collection,
        json!({
            "household_access": "hidden",
            "user_group_grants": [
                {"user_group_id": family, "access": "view"},
                {"user_group_id": friends, "access": "edit"},
            ],
        }),
    )
    .await;
    let undone = kim
        .post(&format!("/api/change-sets/{}/undo", id(&given)), None)
        .await;
    assert_status(&undone, StatusCode::OK);
    assert_eq!(
        undone.body["objects"][0]["fields"],
        json!([{"field": of_family, "old": "view", "new": null, "name": "Household"}])
    );
    assert!(!sees(&mut house.sam.browser, house.ids).await);
    assert!(sees(&mut house.alex.browser, house.ids).await);
    let undoing = undone.body["change_set_id"].as_i64().unwrap();
    // Someone who may only edit the Collection can't.
    let refused = house
        .alex
        .browser
        .post(&format!("/api/change-sets/{undoing}/undo"), None)
        .await;
    assert_status(&refused, StatusCode::FORBIDDEN);
    let again = kim
        .post(&format!("/api/change-sets/{undoing}/undo"), None)
        .await;
    assert_status(&again, StatusCode::OK);
    assert!(sees(&mut house.sam.browser, house.ids).await);

    // Taken away together with another change, and then the group is
    // deleted: the rest is put back without it, saying why.
    let since = newest_change_set(kim).await;
    shared(
        kim,
        collection,
        json!({"household_access": "view", "user_group_grants": []}),
    )
    .await;
    let taken = only_set_since(kim, since).await;
    let revision = kim
        .get(&format!("/api/collections/{collection}"))
        .await
        .body["revision"]
        .clone();
    for group in [family, friends] {
        let gone = admin
            .browser
            .delete(&format!("/api/user-groups/{group}"))
            .await;
        assert_status(&gone, StatusCode::NO_CONTENT);
    }
    // Which changed nothing in a Collection they had no grant on.
    let now = kim.get(&format!("/api/collections/{collection}")).await;
    assert_eq!(now.body["revision"], revision);
    let undone = kim
        .post(&format!("/api/change-sets/{}/undo", id(&taken)), None)
        .await;
    assert_status(&undone, StatusCode::OK);
    let object = &undone.body["objects"][0];
    assert_eq!(
        object["fields"],
        json!([{"field": "household_access", "old": "view", "new": "hidden"}])
    );
    assert_eq!(
        object["left_out"],
        json!([
            {
                "field": of_family,
                "reason": "deleted_since",
                "message": "the User group Household has been deleted since",
            },
            {
                "field": of_friends,
                "reason": "deleted_since",
                "message": "the User group Friends has been deleted since",
            },
        ])
    );
    assert!(!sees(&mut house.sam.browser, house.ids).await);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn deleting_a_user_group_is_in_its_collections_history(pool: PgPool) {
    let bus = Bus::default();
    let (mut house, mut admin) = hidden(&pool, &bus).await;
    let family = group(&mut admin.browser, "Family", &[house.sam.id]).await;
    let collection = house.ids.collection;
    let before = shared(&mut house.kim.browser, collection, granted(family, "edit")).await;
    let since = newest_change_set(&mut admin.browser).await;
    let gone = admin
        .browser
        .delete(&format!("/api/user-groups/{family}"))
        .await;
    assert_status(&gone, StatusCode::NO_CONTENT);

    let set = only_set_since(&mut house.kim.browser, since).await;
    assert_eq!(set["user"]["name"], "Robin");
    assert_eq!(set["changes"][0]["object"], "collection");
    assert_eq!(
        Value::Object(changed(&set)),
        json!({format!("user_group_grant:{family}"): ["edit", null, "Family"]})
    );
    // A save that started before it is refused.
    let page = house
        .kim
        .browser
        .get(&format!("/api/collections/{collection}"))
        .await;
    assert_eq!(
        page.body["revision"].as_i64().unwrap(),
        before["revision"].as_i64().unwrap() + 1
    );
    // Only the group itself could bring its grant back.
    let preview = admin
        .browser
        .get(&format!("/api/change-sets/{}/undo", id(&set)))
        .await;
    assert_status(&preview, StatusCode::OK);
    assert_eq!(preview.body["possible"], false);
    assert_eq!(
        preview.body["objects"][0]["left_out"][0]["reason"],
        "deleted_since"
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_deleted_collection_comes_back_with_the_user_groups_that_are_left(pool: PgPool) {
    let bus = Bus::default();
    let mut kim = sign_in(&pool, &bus, "Kim", false).await;
    let mut sam = sign_in(&pool, &bus, "Sam", false).await;
    let mut alex = sign_in(&pool, &bus, "Alex", false).await;
    let mut admin = sign_in(&pool, &bus, "Robin", true).await;
    let family = group(&mut admin.browser, "Family", &[sam.id]).await;
    let friends = group(&mut admin.browser, "Friends", &[alex.id]).await;
    let collection = id(&created(
        kim.browser
            .post("/api/collections", Some(json!({"name": "CDs"})))
            .await,
    )
    .await);
    shared(
        &mut kim.browser,
        collection,
        json!({
            "household_access": "hidden",
            "user_group_grants": [
                {"user_group_id": family, "access": "edit"},
                {"user_group_id": friends, "access": "view"},
            ],
        }),
    )
    .await;
    let uri = format!("/api/collections/{collection}");
    assert_status(&kim.browser.delete(&uri).await, StatusCode::NO_CONTENT);
    let deleted: i64 = newest_change_set(&mut admin.browser).await;
    let gone = admin
        .browser
        .delete(&format!("/api/user-groups/{friends}"))
        .await;
    assert_status(&gone, StatusCode::NO_CONTENT);

    let undone = admin
        .browser
        .post(&format!("/api/change-sets/{deleted}/undo"), None)
        .await;
    assert_status(&undone, StatusCode::OK);
    assert_eq!(
        undone.body["objects"][0]["left_out"],
        json!([{
            "field": format!("user_group_grant:{friends}"),
            "reason": "deleted_since",
            "message": "the User group Friends has been deleted since",
        }])
    );
    let sharing = kim.browser.get(&format!("{uri}/sharing")).await;
    assert_status(&sharing, StatusCode::OK);
    assert_eq!(sharing.body["household_access"], "hidden");
    assert_eq!(
        sharing.body["user_group_grants"],
        json!([{"user_group": {"id": family, "name": "Family"}, "access": "edit"}])
    );
    assert_status(&sam.browser.get(&uri).await, StatusCode::OK);
    assert_status(&alex.browser.get(&uri).await, StatusCode::NOT_FOUND);
}

/// The Copies `browser`'s User finds with `query`, by id. The total has to
/// agree: a count would tell of one that isn't listed.
async fn finds(browser: &mut Browser, query: &str) -> Vec<i64> {
    let page = browser.get(&format!("/api/copies?{query}")).await;
    assert_status(&page, StatusCode::OK);
    let mut found = ids(&page.body["copies"]);
    assert_eq!(page.body["total"], found.len(), "{query}");
    found.sort_unstable();
    found
}

/// The filter looks in Copies' notes and at where they are kept (#1231). It
/// finds only Copies the User may see, so it can't be asked what a hidden
/// one's notes say, what its Collection is called or whether a Location has
/// one: not without access, and not once a User group's is taken away.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_filter_says_nothing_of_copies_a_user_may_not_see(pool: PgPool) {
    let bus = Bus::default();
    let (mut house, mut admin) = hidden(&pool, &bus).await;
    let family = group(&mut admin.browser, "Family", &[house.sam.id]).await;
    let mut locations = vec![];
    for (name, parent) in [("Attic", None), ("Crate", Some(0)), ("Cellar", None)] {
        let parent = parent.map(|at: usize| locations[at]);
        let location = json!({"name": name, "parent_id": parent});
        let kim = &mut house.kim.browser;
        locations.push(id(&created(
            kim.post("/api/locations", Some(location)).await,
        )
        .await));
    }
    let hidden_copy = house.ids.copy;
    let written = house
        .kim
        .browser
        .put(
            &format!("/api/copies/{hidden_copy}"),
            json!({
                "collection_id": house.ids.collection,
                "location_id": locations[1],
                "notes": "Lent to Alex",
            }),
        )
        .await;
    assert_status(&written, StatusCode::OK);
    // Sam has a Copy of the same Release, in a Collection of their own.
    let sam = &mut house.sam.browser;
    let own = id(&created(
        sam.post("/api/collections", Some(json!({"name": "Shelf of Sam"})))
            .await,
    )
    .await);
    let own_copy = id(&created(
        sam.post(
            "/api/copies",
            Some(json!({
                "collection_id": own,
                "release_id": house.ids.release,
                "location_id": locations[2],
                "notes": "Bought in Turku",
            })),
        )
        .await,
    )
    .await);

    // What is Kim's Copy's alone: its notes, its Collection's name, its
    // Location and the one above that.
    let scoped = format!("q=lent&collection_id={}", house.ids.collection);
    let kims = ["q=lent", "q=kim%27s", "q=crate", "q=attic", &scoped];
    let everyones = "q=example";
    for (grant, seen) in [
        (None, false),
        (Some("view"), true),
        (Some("edit"), true),
        (None, false),
    ] {
        let sharing = match grant {
            Some(access) => granted(family, access),
            None => json!({"household_access": "hidden", "user_group_grants": []}),
        };
        shared(&mut house.kim.browser, house.ids.collection, sharing).await;
        for query in kims {
            let expected = if seen { vec![hidden_copy] } else { vec![] };
            let found = finds(&mut house.sam.browser, query).await;
            assert_eq!(found, expected, "{query} with {grant:?}");
            let alex = finds(&mut house.alex.browser, query).await;
            assert_eq!(alex, [0; 0], "{query} for someone in no group");
            let kim = finds(&mut house.kim.browser, query).await;
            assert_eq!(kim, [hidden_copy], "{query} for its owner");
        }
        // The Release finds the Copies of it that Sam may see.
        let mut copies = vec![own_copy];
        if seen {
            copies.insert(0, hidden_copy);
        }
        assert_eq!(finds(&mut house.sam.browser, everyones).await, copies);
        assert_eq!(finds(&mut house.sam.browser, "q=turku").await, [own_copy]);
    }

    // A member taken out of the group finds nothing from then on.
    shared(
        &mut house.kim.browser,
        house.ids.collection,
        granted(family, "view"),
    )
    .await;
    assert_eq!(finds(&mut house.sam.browser, "q=lent").await, [hidden_copy]);
    remove(&mut admin.browser, family, house.sam.id).await;
    for query in kims {
        assert_eq!(finds(&mut house.sam.browser, query).await, [0; 0]);
    }

    // The Release list, which everyone sees whole, never looks at Copies.
    for signed in [&mut house.kim, &mut house.sam, &mut admin] {
        for query in kims.iter().filter(|query| !query.contains('&')) {
            let page = signed.browser.get(&format!("/api/releases?{query}")).await;
            assert_status(&page, StatusCode::OK);
            assert_eq!(page.body["total"], 0, "{query}");
        }
    }
}

/// The Release and the Artist list sort by their Copies' count and rip state
/// (#1232): of the Copies the User may see, or the order would tell of the
/// others.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_order_says_nothing_of_copies_a_user_may_not_see(pool: PgPool) {
    let bus = Bus::default();
    let (mut house, mut admin) = hidden(&pool, &bus).await;
    let family = group(&mut admin.browser, "Family", &[house.sam.id]).await;
    // Kim's Release has two Copies, both hidden, one of them ripped.
    let kim = &mut house.kim.browser;
    let another = json!({"collection_id": house.ids.collection, "release_id": house.ids.release});
    created(kim.post("/api/copies", Some(another)).await).await;
    let ripped = sqlx::query(
        "INSERT INTO rips (disc_id, medium_id, drive_vendor, drive_model, read_offset, \
         verdict, verification, log) \
         SELECT id, medium_id, 'SMOKE', 'W', 6, 'accurate', '{}', '' \
         FROM discs WHERE copy_id = $1",
    )
    .bind(house.ids.copy)
    .execute(&pool)
    .await
    .unwrap();
    assert!(ripped.rows_affected() > 0);
    // Sam's has one that everyone sees, and isn't ripped.
    let sam = &mut house.sam.browser;
    let name = json!({"name": {"original": "Zed"}, "sort_name": "Zed"});
    let zed = id(&created(sam.post("/api/artists", Some(name)).await).await);
    let release = json!({
        "title": {"original": "Zed"},
        "artist_credit": {"entries": [{"artist_id": zed}]},
        "media": [{"position": 1, "format": "cd"}],
    });
    let zeds = id(&created(sam.post("/api/releases", Some(release)).await).await);
    let shelf = json!({"name": "Shelf of Sam"});
    let shelf = id(&created(sam.post("/api/collections", Some(shelf)).await).await);
    let copy = json!({"collection_id": shelf, "release_id": zeds});
    created(sam.post("/api/copies", Some(copy)).await).await;

    let credited = format!("/api/releases/{}", house.ids.release);
    let credited = house.kim.browser.get(&credited).await.body;
    let kims_artist = id(&credited["artist_credit"]["entries"][0]["artist"]);
    for (grant, seen) in [(None, false), (Some("view"), true), (None, false)] {
        let sharing = match grant {
            Some(access) => granted(family, access),
            None => json!({"household_access": "hidden", "user_group_grants": []}),
        };
        shared(&mut house.kim.browser, house.ids.collection, sharing).await;
        for (signed, seen) in [
            (&mut house.kim, true),
            (&mut house.sam, seen),
            (&mut house.alex, false),
        ] {
            for (list, sort, kims, sams) in [
                ("releases", "copies", house.ids.release, zeds),
                ("releases", "rip_state", house.ids.release, zeds),
                ("artists", "copies", kims_artist, zed),
                ("artists", "ripped", kims_artist, zed),
            ] {
                let page = format!("/api/{list}?sort={sort}&order=desc");
                let page = signed.browser.get(&page).await;
                assert_status(&page, StatusCode::OK);
                let expected = if seen { [kims, sams] } else { [sams, kims] };
                let found = ids(&page.body[list]);
                assert_eq!(found, expected, "{list} by {sort} with {grant:?}");
            }
        }
    }
}

/// A token sees what its User does through a group, and loses it with them.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_token_follows_its_users_groups(pool: PgPool) {
    let bus = Bus::default();
    let (mut house, mut admin) = hidden(&pool, &bus).await;
    let family = group(&mut admin.browser, "Family", &[house.sam.id]).await;
    shared(
        &mut house.kim.browser,
        house.ids.collection,
        granted(family, "view"),
    )
    .await;
    let made = created(
        house
            .sam
            .browser
            .post("/api/me/tokens", Some(json!({"name": "script"})))
            .await,
    )
    .await;
    let token = made["token"].as_str().unwrap().to_owned();
    let uri = format!("/api/copies/{}", house.ids.copy);
    let mut script = Browser::new(app(&pool, &bus));
    assert_status(&script.get_with_token(&uri, &token).await, StatusCode::OK);
    // It reads the groups, too.
    let groups = script.get_with_token("/api/user-groups", &token).await;
    assert_eq!(groups.body[0]["name"], "Family");
    remove(&mut admin.browser, family, house.sam.id).await;
    assert_status(
        &script.get_with_token(&uri, &token).await,
        StatusCode::NOT_FOUND,
    );
}
