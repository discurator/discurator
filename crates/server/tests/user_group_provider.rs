//! User groups' members from the identity provider (#1335, ADR 0023), signed
//! in through the fake one: who is in a group and how, what that gives them,
//! and what the streams that are open hear of it.

use crate::access::{Household, Signed, assert_status, edits, id, sees, shared};
use crate::auth::{GROUP, auth_with, sign_in};
use crate::support::{
    self, Browser, EventStream,
    fake_oidc::{FakeProvider, Person},
};
use crate::user_groups::{add, granted, group, hears, hidden, remove};

use axum::{Router, http::StatusCode};
use discurator_server::{AppState, auth::session, events::Bus, router, user_groups};
use serde_json::{Value, json};
use sqlx::PgPool;

/// What the provider calls the group the tests are about.
const HOUSEHOLD: &str = "household";

/// A server with the fake provider, and Kim's Collection, which only the
/// User group `family` may see.
struct Server {
    pool: PgPool,
    provider: FakeProvider,
    app: Router,
    bus: Bus,
    house: Household,
    admin: Signed,
    family: i64,
}

impl Server {
    async fn new(pool: PgPool) -> Self {
        let provider = FakeProvider::start().await;
        // As the server does when it starts.
        user_groups::set_provider(&pool, Some(&provider.issuer))
            .await
            .unwrap();
        let bus = Bus::default();
        let (mut house, mut admin) = hidden(&pool, &bus).await;
        let family = group(&mut admin.browser, "Family", &[]).await;
        let grant = granted(family, "view");
        shared(&mut house.kim.browser, house.ids.collection, grant).await;
        let app = router(AppState {
            auth: auth_with(&provider).into(),
            events: bus.clone(),
            ..support::state(pool.clone())
        });
        Self {
            pool,
            provider,
            app,
            bus,
            house,
            admin,
            family,
        }
    }

    /// `subject` signs in through the provider, which has them in `groups`
    /// beside the one that lets them in.
    async fn sign_in(&self, subject: &str, groups: &[&str]) -> Signed {
        let mut browser = Browser::new(self.app.clone());
        let person = Person::new(subject, &[&[GROUP], groups].concat());
        let done = sign_in(&mut browser, &self.provider, &person, "/").await;
        assert_status(&done, StatusCode::SEE_OTHER);
        let id = id(&browser.get("/api/me").await.body);
        let cookie = format!("{}={}", session::COOKIE, browser.cookies[session::COOKIE]);
        Signed {
            id,
            browser,
            cookie,
        }
    }

    /// Name the provider's group `name` on the User group, or none.
    async fn name(&mut self, name: Option<&str>) -> Value {
        let named = self
            .admin
            .browser
            .patch(
                &format!("/api/user-groups/{}", self.family),
                json!({"provider_group": name}),
            )
            .await;
        assert_status(&named, StatusCode::OK);
        named.body
    }

    /// Who is in the User group, each as `[id, by_hand, from_provider]`.
    async fn members(&mut self) -> Vec<(i64, bool, bool)> {
        let uri = format!("/api/user-groups/{}", self.family);
        let group = self.house.alex.browser.get(&uri).await.body;
        let members = group["members"].as_array().unwrap().iter();
        members
            .map(|member| {
                (
                    id(member),
                    member["by_hand"].as_bool().unwrap(),
                    member["from_provider"].as_bool().unwrap(),
                )
            })
            .collect()
    }

    async fn stream(&self, of: &Signed) -> EventStream {
        let mut stream = EventStream::open(&self.app, &of.cookie, None).await;
        stream.next().await;
        stream
    }

    /// Kim changes a Copy in the Collection, which those who may see it hear.
    async fn change_a_copy(&mut self) {
        let done = edits(&mut self.house.kim.browser, self.house.ids).await;
        assert_eq!(done, StatusCode::OK);
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_sign_in_joins_and_leaves_and_open_streams_follow(pool: PgPool) {
    let mut server = Server::new(pool).await;
    let (ids, collection, family) = (server.house.ids, server.house.ids.collection, server.family);
    server.name(Some(HOUSEHOLD)).await;
    let mut sam = server.sign_in("sam", &["others"]).await;
    assert!(!sees(&mut sam.browser, ids).await);
    assert_eq!(server.members().await, []);
    let mut stream = server.stream(&sam).await;
    let changed = json!({"type": "user_group_changed", "user_group_id": family});

    // They join at the provider, which their next sign-in tells the server:
    // in another browser, and the one that was open already follows.
    server.change_a_copy().await;
    assert!(stream.is_quiet().await);
    let mut phone = server.sign_in("sam", &["others", HOUSEHOLD]).await;
    assert_eq!(phone.id, sam.id);
    assert_eq!(server.members().await, [(sam.id, false, true)]);
    assert!(sees(&mut sam.browser, ids).await);
    assert!(sees(&mut phone.browser, ids).await);
    assert_eq!(edits(&mut phone.browser, ids).await, StatusCode::FORBIDDEN);
    assert_eq!(stream.next_event().await.1, changed);
    hears(&mut stream, "collection_changed", collection).await;
    server.change_a_copy().await;
    hears(&mut stream, "copy_changed", collection).await;

    // One that changes nothing tells nobody anything.
    server.sign_in("sam", &[HOUSEHOLD]).await;
    assert!(stream.is_quiet().await);

    // They leave, and the next sign-in takes away what it gave, in every
    // session and open stream.
    server.sign_in("sam", &["others"]).await;
    assert_eq!(server.members().await, []);
    assert!(!sees(&mut sam.browser, ids).await);
    assert!(!sees(&mut phone.browser, ids).await);
    assert_eq!(stream.next_event().await.1, changed);
    hears(&mut stream, "collection_changed", collection).await;
    server.change_a_copy().await;
    assert!(stream.is_quiet().await);

    // Someone whose first sign-in has it is in from the start.
    let mut robin = server.sign_in("robin", &[HOUSEHOLD]).await;
    assert!(sees(&mut robin.browser, ids).await);
    let mut stream = server.stream(&robin).await;
    server.change_a_copy().await;
    hears(&mut stream, "copy_changed", collection).await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_member_both_ways_stays_until_both_are_gone(pool: PgPool) {
    let mut server = Server::new(pool).await;
    let (ids, family) = (server.house.ids, server.family);
    server.name(Some(HOUSEHOLD)).await;
    let mut sam = server.sign_in("sam", &[HOUSEHOLD]).await;
    add(&mut server.admin.browser, family, sam.id).await;
    assert_eq!(server.members().await, [(sam.id, true, true)]);

    // Taken out by hand, the provider still has them in it.
    remove(&mut server.admin.browser, family, sam.id).await;
    assert_eq!(server.members().await, [(sam.id, false, true)]);
    assert!(sees(&mut sam.browser, ids).await);
    remove(&mut server.admin.browser, family, sam.id).await;
    assert_eq!(server.members().await, [(sam.id, false, true)]);

    // Out at the provider, being added by hand still counts.
    add(&mut server.admin.browser, family, sam.id).await;
    let mut stream = server.stream(&sam).await;
    server.sign_in("sam", &[]).await;
    assert_eq!(server.members().await, [(sam.id, true, false)]);
    assert!(sees(&mut sam.browser, ids).await);
    assert_eq!(stream.next_event().await.1["type"], "user_group_changed");
    hears(&mut stream, "collection_changed", ids.collection).await;
    server.change_a_copy().await;
    hears(&mut stream, "copy_changed", ids.collection).await;

    remove(&mut server.admin.browser, family, sam.id).await;
    assert_eq!(server.members().await, []);
    assert!(!sees(&mut sam.browser, ids).await);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn naming_a_group_works_at_once_for_those_who_have_signed_in(pool: PgPool) {
    let mut server = Server::new(pool).await;
    let (ids, collection) = (server.house.ids, server.house.ids.collection);
    let mut sam = server.sign_in("sam", &[HOUSEHOLD, "Books"]).await;
    let robin = server.sign_in("robin", &["books", HOUSEHOLD]).await;
    let mut stream = server.stream(&sam).await;

    // An Administrator sees the names there are, and who has each.
    let user =
        |signed: &Signed, name: &str| json!({"id": signed.id, "name": name, "username": null});
    let (sams, robins) = (user(&sam, "sam Example"), user(&robin, "robin Example"));
    let list = server
        .admin
        .browser
        .get("/api/identity-provider/groups")
        .await;
    assert_status(&list, StatusCode::OK);
    assert_eq!(
        list.body,
        json!([
            {"name": "Books", "users": [sams]},
            {"name": "books", "users": [robins]},
            {"name": GROUP, "users": [robins, sams]},
            {"name": HOUSEHOLD, "users": [robins, sams]},
        ])
    );
    let refused = sam.browser.get("/api/identity-provider/groups").await;
    assert_status(&refused, StatusCode::FORBIDDEN);

    // Naming one puts them in, its case being the provider's.
    let family = server.name(Some("Books")).await;
    assert_eq!(family["provider_group"], "Books");
    assert_eq!(server.members().await, [(sam.id, false, true)]);
    assert!(sees(&mut sam.browser, ids).await);
    assert_eq!(stream.next_event().await.1["type"], "user_group_changed");
    hears(&mut stream, "collection_changed", collection).await;
    server.change_a_copy().await;
    hears(&mut stream, "copy_changed", collection).await;

    // Only Administrators are told which it is.
    let uri = format!("/api/user-groups/{}", server.family);
    assert_eq!(
        server.admin.browser.get(&uri).await.body["provider_group"],
        "Books"
    );
    assert_eq!(
        sam.browser.get(&uri).await.body["provider_group"],
        Value::Null
    );
    let listed = sam.browser.get("/api/user-groups").await.body;
    assert_eq!(listed[0]["provider_group"], Value::Null);

    // A client that changes the name alone leaves it.
    let renamed = server
        .admin
        .browser
        .patch(&uri, json!({"name": "The family"}))
        .await;
    assert_eq!(renamed.body["provider_group"], "Books");
    assert!(sees(&mut sam.browser, ids).await);
    assert_eq!(stream.next_event().await.1["type"], "user_group_changed");
    hears(&mut stream, "collection_changed", collection).await;

    // Nothing is done of one that can't be.
    for bad in ["", "  ", "a\nb", &"x".repeat(1001)] {
        let refused = server
            .admin
            .browser
            .patch(&uri, json!({"name": "Other", "provider_group": bad}))
            .await;
        assert_status(&refused, StatusCode::BAD_REQUEST);
    }
    let kept = server.admin.browser.get(&uri).await.body;
    assert_eq!(kept["name"], "The family");
    assert_eq!(kept["provider_group"], "Books");

    // Naming none takes them out again.
    assert_eq!(server.name(None).await["provider_group"], Value::Null);
    assert_eq!(server.members().await, []);
    assert!(!sees(&mut sam.browser, ids).await);
    assert_eq!(stream.next_event().await.1["type"], "user_group_changed");
    hears(&mut stream, "collection_changed", collection).await;
    server.change_a_copy().await;
    assert!(stream.is_quiet().await);
}

/// Made with one, its people are in it from the start, and it's never made
/// without the one asked for.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_group_is_made_with_the_providers_in_one_go(pool: PgPool) {
    let mut server = Server::new(pool).await;
    let ids = server.house.ids;
    let mut sam = server.sign_in("sam", &["Books"]).await;
    let mut stream = server.stream(&sam).await;
    let admin = &mut server.admin.browser;

    for bad in ["", "  ", "a\nb", &"x".repeat(1001)] {
        let club = json!({"name": "Book club", "provider_group": bad});
        let refused = admin.post("/api/user-groups", Some(club)).await;
        assert_status(&refused, StatusCode::BAD_REQUEST);
    }
    let listed = admin.get("/api/user-groups").await.body;
    assert_eq!(listed.as_array().unwrap().len(), 1, "{listed}");

    let club = json!({"name": "Book club", "provider_group": "Books"});
    let made = admin.post("/api/user-groups", Some(club)).await;
    assert_status(&made, StatusCode::CREATED);
    assert_eq!(made.body["provider_group"], "Books");
    assert_eq!(made.body["members"][0]["id"], sam.id);
    assert_eq!(made.body["members"][0]["from_provider"], true);
    assert_eq!(stream.next_event().await.1["type"], "user_group_changed");

    // What is shared with it from then on reaches them.
    let grant = granted(id(&made.body), "view");
    shared(&mut server.house.kim.browser, ids.collection, grant).await;
    assert!(sees(&mut sam.browser, ids).await);
    hears(&mut stream, "collection_changed", ids.collection).await;
    server.change_a_copy().await;
    hears(&mut stream, "copy_changed", ids.collection).await;

    // `null` is none, as when it's left out.
    let none = json!({"name": "Neighbours", "provider_group": null});
    let made = server
        .admin
        .browser
        .post("/api/user-groups", Some(none))
        .await;
    assert_status(&made, StatusCode::CREATED);
    assert_eq!(made.body["provider_group"], Value::Null);
    assert_eq!(made.body["members"], json!([]));
}

/// Restarted without the provider, or with another, nobody is in a group
/// through it, whatever their last sign-in said, until it is back.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn only_the_provider_the_server_runs_with_counts(pool: PgPool) {
    let mut server = Server::new(pool).await;
    let (ids, family) = (server.house.ids, server.family);
    server.name(Some(HOUSEHOLD)).await;
    let mut sam = server.sign_in("sam", &[HOUSEHOLD]).await;
    let mut robin = server.sign_in("robin", &[HOUSEHOLD]).await;
    add(&mut server.admin.browser, family, robin.id).await;
    let groups = "/api/identity-provider/groups";

    let issuer = server.provider.issuer.clone();
    for provider in [None, Some("https://another.example/"), Some(&*issuer)] {
        user_groups::set_provider(&server.pool, provider)
            .await
            .unwrap();
        server.bus.sharing().reload(&server.pool).await.unwrap();
        let on = provider == Some(&*issuer);
        assert_eq!(sees(&mut sam.browser, ids).await, on, "{provider:?}");
        assert!(sees(&mut robin.browser, ids).await, "{provider:?}");
        let mut expected = vec![(robin.id, true, on)];
        if on {
            expected.push((sam.id, false, true));
        }
        assert_eq!(server.members().await, expected, "{provider:?}");
        let seen = server.admin.browser.get(groups).await.body;
        assert_eq!(seen != json!([]), on, "{provider:?}: {seen}");
        let mut stream = server.stream(&sam).await;
        server.change_a_copy().await;
        assert_eq!(stream.is_quiet().await, !on, "{provider:?}");
    }
}
