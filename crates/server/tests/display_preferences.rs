//! Each User's display preferences (`/api/me`, `PATCH /api/me/preferences`):
//! which form of every name and title their responses show, and how their
//! lists sort by title.

use crate::support;

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use discurator_server::auth::{self, Auth, Identity, session};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{Browser, Response};

/// A browser with `subject`'s session, signing them up on the way.
async fn signed_in(pool: &PgPool, subject: &str) -> Browser {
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
    browser
}

fn assert_ok(response: &Response) {
    assert!(response.status.is_success(), "{:?}", response.body);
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

async fn prefer(browser: &mut Browser, entries: Value) -> Response {
    let response = browser
        .patch("/api/me/preferences", json!({"display_variants": entries}))
        .await;
    assert_ok(&response);
    response
}

async fn create(browser: &mut Browser, uri: &str, body: Value) -> i64 {
    let response = browser.post(uri, Some(body)).await;
    assert_eq!(response.status, StatusCode::CREATED, "{:?}", response.body);
    response.body["id"].as_i64().unwrap()
}

/// The household: 宇多田ヒカル (with a romanisation) and 椎名林檎 (without
/// one), and three Releases with their Copies in one Collection.
struct Household {
    hatsukoi: i64,
    tokyo: i64,
}

async fn household(browser: &mut Browser) -> Household {
    let utada = create(
        browser,
        "/api/artists",
        json!({"name": {"original": "宇多田ヒカル",
                         "variants": [{"tag": "ja-Latn", "value": "Utada Hikaru"}]}}),
    )
    .await;
    let shiina = create(
        browser,
        "/api/artists",
        json!({"name": {"original": "椎名林檎"}}),
    )
    .await;
    let collection = create(browser, "/api/collections", json!({"name": "Shelf"})).await;
    let release = |title: Value| {
        json!({
            "title": title,
            "artist_credit": {"entries": [
                {"artist_id": utada, "join_phrase": " feat. "},
                {"artist_id": shiina},
            ]},
            "media": [{"position": 1, "tracks": [
                {"position": 1, "title": {"original": "誓い",
                    "variants": [{"tag": "ja-Latn", "value": "Chikai"}]}},
            ]}],
        })
    };
    // In the Original, 初恋 < 東京 < Zebra (by code point); in romaji,
    // Hatsukoi < Tōkyō < Zebra; in English, First Love < Tokyo < Zebra.
    let hatsukoi = create(
        browser,
        "/api/releases",
        release(json!({"original": "初恋", "variants": [
            {"tag": "en", "value": "First Love"},
            {"tag": "ja-Latn", "value": "Hatsukoi"},
        ]})),
    )
    .await;
    let tokyo = create(
        browser,
        "/api/releases",
        release(json!({"original": "東京", "variants": [
            {"tag": "en", "value": "Tokyo"},
            {"tag": "ja-Latn", "value": "Tōkyō"},
        ]})),
    )
    .await;
    // Sorts after both in every form, but before them in romaji if a
    // missing Variant fell back to anything but the Original.
    let zebra = create(
        browser,
        "/api/releases",
        release(json!({"original": "Zebra"})),
    )
    .await;
    // An Original that sorts first only when titles are sorted by their
    // Originals.
    let aardvark = create(
        browser,
        "/api/releases",
        release(json!({"original": "Aardvark", "variants": [{"tag": "ja-Latn", "value": "Zzz"}]})),
    )
    .await;
    for release_id in [hatsukoi, tokyo, zebra, aardvark] {
        create(
            browser,
            "/api/copies",
            json!({"collection_id": collection, "release_id": release_id}),
        )
        .await;
    }
    Household { hatsukoi, tokyo }
}

fn titles(list: &Value, key: &str) -> Vec<String> {
    list[key]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            let release = if key == "copies" {
                &item["release"]
            } else {
                item
            };
            release["title"]["display"]["value"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn two_users_see_one_release_in_their_own_forms(pool: PgPool) {
    let mut kim = signed_in(&pool, "kim").await;
    let mut lee = signed_in(&pool, "lee").await;
    let Household { hatsukoi, .. } = household(&mut kim).await;
    prefer(&mut kim, json!(["ja-Latn"])).await;
    // Lee prefers nothing: the Original.

    let uri = format!("/api/releases/{hatsukoi}");
    let for_kim = kim.get(&uri).await.body;
    let for_lee = lee.get(&uri).await.body;
    assert_eq!(
        for_kim["title"]["display"],
        json!({"value": "Hatsukoi", "tag": "ja-Latn"})
    );
    assert_eq!(
        for_lee["title"]["display"],
        json!({"value": "初恋", "tag": null})
    );
    // The Original and every Variant are always there, whatever is shown.
    for body in [&for_kim, &for_lee] {
        assert_eq!(body["title"]["original"], "初恋");
        assert_eq!(body["title"]["variants"].as_array().unwrap().len(), 2);
    }
    // Media, Tracks and Artists too.
    let track = &for_kim["media"][0]["tracks"][0]["title"];
    assert_eq!(track["display"]["value"], "Chikai");
    assert_eq!(track["original"], "誓い");
    let utada = &for_kim["artist_credit"]["entries"][0]["artist"]["name"];
    assert_eq!(utada["display"]["value"], "Utada Hikaru");
    let utada = &for_lee["artist_credit"]["entries"][0]["artist"]["name"];
    assert_eq!(utada["display"]["value"], "宇多田ヒカル");

    // And in lists: Releases, Copies, Artists.
    let kim_releases = kim.get("/api/releases?sort=title").await.body;
    assert!(titles(&kim_releases, "releases").contains(&"Hatsukoi".to_owned()));
    let lee_copies = lee.get("/api/copies?sort=title").await.body;
    assert!(titles(&lee_copies, "copies").contains(&"初恋".to_owned()));
    let kim_copy = kim
        .get(&format!("/api/releases/{hatsukoi}/copies"))
        .await
        .body;
    assert_eq!(
        kim_copy[0]["release"]["title"]["display"]["value"],
        "Hatsukoi"
    );
    let artists = kim.get("/api/artists?q=utada").await.body;
    assert_eq!(
        artists["artists"][0]["name"]["display"]["value"],
        "Utada Hikaru"
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn credits_are_resolved_entry_by_entry(pool: PgPool) {
    let mut kim = signed_in(&pool, "kim").await;
    let Household { tokyo, .. } = household(&mut kim).await;
    prefer(&mut kim, json!(["ja-Latn"])).await;

    let credit = &kim.get(&format!("/api/releases/{tokyo}")).await.body["artist_credit"];
    // 椎名林檎 has no romanisation, so she alone stays in the Original.
    assert_eq!(credit["display"], "Utada Hikaru feat. 椎名林檎");
    assert_eq!(credit["original"], "宇多田ヒカル feat. 椎名林檎");
    // In list summaries too.
    let copies = kim.get("/api/copies").await.body;
    assert_eq!(
        copies["copies"][0]["release"]["artist_credit"]["display"],
        "Utada Hikaru feat. 椎名林檎"
    );
    // A credit preview is shown the same way.
    let artist_ids: Vec<i64> = credit["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["artist"]["id"].as_i64().unwrap())
        .collect();
    let preview = kim
        .post(
            "/api/artist-credits/preview",
            Some(json!({"entries": [
                {"artist_id": artist_ids[1], "join_phrase": " & "},
                {"artist_id": artist_ids[0], "credited_name": {"original": "ヒカル",
                    "variants": [{"tag": "ja-Latn", "value": "Hikaru"}]}},
            ]})),
        )
        .await;
    assert_ok(&preview);
    assert_eq!(preview.body["display"], "椎名林檎 & Hikaru");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn wildcards_pick_any_matching_variant(pool: PgPool) {
    let mut kim = signed_in(&pool, "kim").await;
    let Household { tokyo, .. } = household(&mut kim).await;
    let uri = format!("/api/releases/{tokyo}");
    let shown = |body: &Value| body["title"]["display"].clone();

    // `*-Latn` matches `en` (Latin by default) and `ja-Latn`: the fewer
    // subtags win, so English.
    prefer(&mut kim, json!(["*-Latn"])).await;
    assert_eq!(
        shown(&kim.get(&uri).await.body),
        json!({"value": "Tokyo", "tag": "en"})
    );
    // An earlier entry that matches wins over the wildcard.
    prefer(&mut kim, json!(["ja-Latn", "*-Latn"])).await;
    assert_eq!(shown(&kim.get(&uri).await.body)["value"], "Tōkyō");
    // `ja` matches every Japanese Variant; entries that match nothing are
    // skipped.
    prefer(&mut kim, json!(["fr", "ja"])).await;
    assert_eq!(shown(&kim.get(&uri).await.body)["tag"], "ja-Latn");
    // `original` stops the search.
    prefer(&mut kim, json!(["fr", "original"])).await;
    assert_eq!(shown(&kim.get(&uri).await.body)["value"], "東京");
    // `*` matches any Variant at all.
    prefer(&mut kim, json!(["*"])).await;
    assert_eq!(shown(&kim.get(&uri).await.body)["tag"], "en");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn lists_sort_titles_in_each_users_forms(pool: PgPool) {
    let mut kim = signed_in(&pool, "kim").await;
    let mut lee = signed_in(&pool, "lee").await;
    let mut sam = signed_in(&pool, "sam").await;
    household(&mut kim).await;
    prefer(&mut kim, json!(["ja-Latn"])).await;
    prefer(&mut sam, json!(["en"])).await;

    for (list, uri) in [("releases", "/api/releases"), ("copies", "/api/copies")] {
        let sorted = |body: Value| titles(&body, list);
        // Lee: by the Original, ignoring case.
        assert_eq!(
            sorted(lee.get(&format!("{uri}?sort=title")).await.body),
            ["Aardvark", "Zebra", "初恋", "東京"]
        );
        // Kim: by romaji where there is some, else the Original.
        assert_eq!(
            sorted(kim.get(&format!("{uri}?sort=title")).await.body),
            ["Hatsukoi", "Tōkyō", "Zebra", "Zzz"]
        );
        assert_eq!(
            sorted(kim.get(&format!("{uri}?sort=title&order=desc")).await.body),
            ["Zzz", "Zebra", "Tōkyō", "Hatsukoi"]
        );
        // The default sort without a search is by title too.
        assert_eq!(
            sorted(kim.get(uri).await.body),
            ["Hatsukoi", "Tōkyō", "Zebra", "Zzz"]
        );
        // Sam: by English, where Aardvark has none.
        assert_eq!(
            sorted(sam.get(&format!("{uri}?sort=title")).await.body),
            ["Aardvark", "First Love", "Tokyo", "Zebra"]
        );
        // Paging follows the same order.
        assert_eq!(
            sorted(
                kim.get(&format!("{uri}?sort=title&limit=2&offset=1"))
                    .await
                    .body
            ),
            ["Tōkyō", "Zebra"]
        );
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn search_finds_every_form_whatever_is_preferred(pool: PgPool) {
    let mut kim = signed_in(&pool, "kim").await;
    let mut lee = signed_in(&pool, "lee").await;
    household(&mut kim).await;
    prefer(&mut kim, json!(["ja-Latn"])).await;
    for browser in [&mut kim, &mut lee] {
        for (q, title) in [
            ("hatsukoi", "初恋"),
            ("初恋", "初恋"),
            ("first love", "初恋"),
        ] {
            let found = browser
                .get(&format!("/api/releases?q={}", urlencode(q)))
                .await;
            assert_ok(&found);
            let originals: Vec<&str> = found.body["releases"]
                .as_array()
                .unwrap()
                .iter()
                .map(|release| release["title"]["original"].as_str().unwrap())
                .collect();
            assert_eq!(originals, [title], "{q}");
        }
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn preferences_are_shown_and_changed_on_me(pool: PgPool) {
    let mut kim = signed_in(&pool, "kim").await;
    let me = kim.get("/api/me").await.body;
    assert_eq!(
        me["preferences"],
        json!({"display_variants": [], "list_views": {}, "accent": "orange"})
    );

    // Tags come back canonical.
    let changed = prefer(&mut kim, json!(["JA-latn", "*-latn", "original"])).await;
    assert_eq!(
        changed.body,
        json!({"display_variants": ["ja-Latn", "*-Latn", "original"], "list_views": {}, "accent": "orange"})
    );
    let me = kim.get("/api/me").await.body;
    assert_eq!(
        me["preferences"]["display_variants"],
        json!(["ja-Latn", "*-Latn", "original"])
    );
    // A field left out stays as it is.
    let unchanged = kim.patch("/api/me/preferences", json!({})).await;
    assert_ok(&unchanged);
    assert_eq!(unchanged.body["display_variants"][0], "ja-Latn");
    // Another User's are their own.
    let mut lee = signed_in(&pool, "lee").await;
    assert_eq!(
        lee.get("/api/me").await.body["preferences"]["display_variants"],
        json!([])
    );
    // Signing in again keeps them.
    let mut kim = signed_in(&pool, "kim").await;
    assert_eq!(
        kim.get("/api/me").await.body["preferences"]["display_variants"][0],
        "ja-Latn"
    );
    // An empty list is the Original again.
    let cleared = prefer(&mut kim, json!([])).await;
    assert_eq!(
        cleared.body,
        json!({"display_variants": [], "list_views": {}, "accent": "orange"})
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn list_views_are_kept_per_list(pool: PgPool) {
    let mut kim = signed_in(&pool, "kim").await;
    let views = |body: &Value| body["list_views"].clone();

    // A list's fields change one by one, columns deduplicated.
    let changed = kim
        .patch(
            "/api/me/preferences",
            json!({"list_views": {"copies": {"page_size": 100, "hidden_columns": ["sleeve", "rip", "sleeve"]}}}),
        )
        .await;
    assert_ok(&changed);
    assert_eq!(
        views(&changed.body),
        json!({"copies": {"page_size": 100, "hidden_columns": ["sleeve", "rip"]}})
    );
    // A field left out stays, as a tab that only changes the sort leaves
    // the columns another tab hid.
    let filters = json!({"version": 1, "values": {"genre": ["Jazz", "Rock"], "year_min": 1990}});
    let changed = kim
        .patch(
            "/api/me/preferences",
            json!({"list_views": {"copies": {"sort": "artist", "order": "desc", "view": "covers", "filters": filters}}}),
        )
        .await;
    assert_ok(&changed);
    assert_eq!(
        views(&changed.body),
        json!({"copies": {
            "page_size": 100,
            "hidden_columns": ["sleeve", "rip"],
            "sort": "artist",
            "order": "desc",
            "view": "covers",
            "filters": filters,
        }})
    );
    // Another list leaves it, and so do the display preferences.
    let changed = kim
        .patch(
            "/api/me/preferences",
            json!({"display_variants": ["ja-Latn"], "list_views": {"jobs": {"page_size": 25}}}),
        )
        .await;
    assert_ok(&changed);
    assert_eq!(views(&changed.body)["jobs"], json!({"page_size": 25}));
    assert_eq!(views(&changed.body)["copies"]["page_size"], 100);
    let unchanged = kim
        .patch("/api/me/preferences", json!({"display_variants": []}))
        .await;
    assert_eq!(views(&unchanged.body)["jobs"]["page_size"], 25);
    // `null` puts a field back as it comes, and the rest follows the User
    // to a new session.
    let changed = kim
        .patch(
            "/api/me/preferences",
            json!({"list_views": {"copies": {"filters": null, "sort": null, "order": null}}}),
        )
        .await;
    assert_ok(&changed);
    let mut kim = signed_in(&pool, "kim").await;
    let me = kim.get("/api/me").await.body;
    assert_eq!(
        me["preferences"]["list_views"],
        json!({"copies": {"page_size": 100, "hidden_columns": ["sleeve", "rip"], "view": "covers"}, "jobs": {"page_size": 25}})
    );
    // No hidden columns is kept apart from the list's own, and follows the
    // User too (#1140); `null` puts the list's own back.
    let changed = kim
        .patch(
            "/api/me/preferences",
            json!({"list_views": {"releases": {"hidden_columns": []}}}),
        )
        .await;
    assert_ok(&changed);
    assert_eq!(
        views(&changed.body)["releases"],
        json!({"hidden_columns": []})
    );
    let mut kim = signed_in(&pool, "kim").await;
    let me = kim.get("/api/me").await.body;
    assert_eq!(
        me["preferences"]["list_views"]["releases"],
        json!({"hidden_columns": []})
    );
    let changed = kim
        .patch(
            "/api/me/preferences",
            json!({"list_views": {"releases": {"hidden_columns": null}}}),
        )
        .await;
    assert_ok(&changed);
    assert_eq!(views(&changed.body)["releases"], json!({}));
    // Bulk jobs and Transfers have their columns too (#1222).
    let changed = kim
        .patch(
            "/api/me/preferences",
            json!({"list_views": {"bulk_jobs": {"hidden_columns": ["by"]},
                                  "transfers": {"hidden_columns": ["why"]}}}),
        )
        .await;
    assert_ok(&changed);
    assert_eq!(
        views(&changed.body)["bulk_jobs"],
        json!({"hidden_columns": ["by"]})
    );
    assert_eq!(
        views(&changed.body)["transfers"],
        json!({"hidden_columns": ["why"]})
    );
    let changed = kim
        .patch(
            "/api/me/preferences",
            json!({"list_views": {"bulk_jobs": null, "transfers": null}}),
        )
        .await;
    assert_ok(&changed);
    // Users keep their columns, sort and filters (#1338).
    let users = json!({"hidden_columns": ["role"], "sort": "last_sign_in", "order": "desc",
                       "filters": {"version": 1, "values": {"state": ["disabled"]}}});
    let changed = kim
        .patch(
            "/api/me/preferences",
            json!({"list_views": {"users": users}}),
        )
        .await;
    assert_ok(&changed);
    assert_eq!(views(&changed.body)["users"], users);
    let me = kim.get("/api/me").await.body;
    assert_eq!(me["preferences"]["list_views"]["users"], users);
    let changed = kim
        .patch(
            "/api/me/preferences",
            json!({"list_views": {"users": null}}),
        )
        .await;
    assert_ok(&changed);
    // User groups have columns and a sort of their own (#1340).
    let groups = json!({"hidden_columns": ["collections"], "sort": "members", "order": "desc"});
    let changed = kim
        .patch(
            "/api/me/preferences",
            json!({"list_views": {"user_groups": groups}}),
        )
        .await;
    assert_ok(&changed);
    assert_eq!(views(&changed.body)["user_groups"], groups);
    let me = kim.get("/api/me").await.body;
    assert_eq!(me["preferences"]["list_views"]["user_groups"], groups);
    let changed = kim
        .patch(
            "/api/me/preferences",
            json!({"list_views": {"user_groups": null}}),
        )
        .await;
    assert_ok(&changed);
    // So have the lists of what there is to review, and Recent Changes (#1234).
    for list in [
        "recent_changes",
        "suggested_copies",
        "suggested_links",
        "found_albums",
    ] {
        let view = json!({"hidden_columns": ["count"], "order": "asc"});
        let changed = kim
            .patch("/api/me/preferences", json!({"list_views": {list: view}}))
            .await;
        assert_ok(&changed);
        let me = kim.get("/api/me").await.body;
        assert_eq!(me["preferences"]["list_views"][list], view);
        let changed = kim
            .patch("/api/me/preferences", json!({"list_views": {list: null}}))
            .await;
        assert_ok(&changed);
    }
    // And `null` for a list puts the whole list back.
    let changed = kim
        .patch(
            "/api/me/preferences",
            json!({"list_views": {"copies": null}}),
        )
        .await;
    assert_ok(&changed);
    assert_eq!(
        views(&changed.body),
        json!({"jobs": {"page_size": 25}, "releases": {}})
    );

    for (views, needle) in [
        (
            json!({"copies": {"page_size": 0}}),
            "page_size must be 1 to 200",
        ),
        (
            json!({"releases": {"page_size": 500}}),
            "page_size must be 1 to 200",
        ),
        (
            json!({"artists": {"hidden_columns": ["Name"]}}),
            "isn't a column id",
        ),
        (json!({"browse": {"page_size": 50}}), "browse"),
        (json!({"copies": {"page": 2}}), "page"),
        (json!({"copies": {"sort": "Title"}}), "isn't a sort name"),
        (json!({"copies": {"view": "grid"}}), "grid"),
        (
            json!({"copies": {"filters": {"version": 1, "values": {"Genre": []}}}}),
            "isn't a filter name",
        ),
        (
            json!({"copies": {"filters": {"version": 0, "values": {}}}}),
            "version must be 1 or more",
        ),
    ] {
        let refused = kim
            .patch("/api/me/preferences", json!({"list_views": views}))
            .await;
        assert_bad_request(&refused, needle);
    }
    let me = kim.get("/api/me").await.body;
    assert_eq!(me["preferences"]["list_views"]["jobs"]["page_size"], 25);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_accent_follows_the_user(pool: PgPool) {
    let mut kim = signed_in(&pool, "kim").await;
    assert_eq!(
        kim.get("/api/me").await.body["preferences"]["accent"],
        "orange"
    );
    let changed = kim
        .patch("/api/me/preferences", json!({"accent": "teal"}))
        .await;
    assert_ok(&changed);
    assert_eq!(changed.body["accent"], "teal");
    // Changing something else keeps it.
    let other = prefer(&mut kim, json!(["ja-Latn"])).await;
    assert_eq!(other.body["accent"], "teal");
    // Another device (a session of its own) sees it; another User doesn't.
    let mut elsewhere = signed_in(&pool, "kim").await;
    assert_eq!(
        elsewhere.get("/api/me").await.body["preferences"]["accent"],
        "teal"
    );
    let mut lee = signed_in(&pool, "lee").await;
    assert_eq!(
        lee.get("/api/me").await.body["preferences"]["accent"],
        "orange"
    );
    // Only the offered accents.
    for accent in ["lime", "Teal"] {
        let refused = kim
            .patch("/api/me/preferences", json!({"accent": accent}))
            .await;
        assert_bad_request(&refused, accent);
    }
    // `null`, like a field left out, keeps it.
    let kept = kim
        .patch("/api/me/preferences", json!({"accent": null}))
        .await;
    assert_eq!(kept.body["accent"], "teal");
    let changed = kim
        .patch("/api/me/preferences", json!({"accent": "violet"}))
        .await;
    assert_eq!(changed.body["accent"], "violet");
    // An accent a later version no longer offers reads as orange.
    sqlx::query("UPDATE users SET accent = 'magenta' WHERE name = 'kim'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        kim.get("/api/me").await.body["preferences"]["accent"],
        "orange"
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn invalid_preferences_are_refused(pool: PgPool) {
    let mut kim = signed_in(&pool, "kim").await;
    prefer(&mut kim, json!(["ja-Latn"])).await;
    for (entries, needle) in [
        (
            json!(["jp"]),
            "`jp` is neither `original` nor a valid language range",
        ),
        (json!(["*-Latin"]), "`*-Latin`"),
        (json!(["ja-*"]), "wildcard"),
        (json!(["Original"]), "`Original`"),
        (json!(["en", "en-Latn"]), "`en` appears twice"),
        (json!(["original", "ja-Latn"]), "comes after `original`"),
        (json!("ja-Latn"), "display_variants"),
    ] {
        let refused = kim
            .patch("/api/me/preferences", json!({"display_variants": entries}))
            .await;
        assert_bad_request(&refused, needle);
    }
    let too_many = [
        "aa", "ab", "af", "ak", "am", "an", "ar", "as", "av", "ay", "az", "ba", "be", "bg", "bi",
        "bm", "bn", "bo", "br", "bs", "ca",
    ];
    let refused = kim
        .patch("/api/me/preferences", json!({"display_variants": too_many}))
        .await;
    assert_bad_request(&refused, "at most 20 entries");
    let refused = kim
        .patch("/api/me/preferences", json!({"mood": "dark"}))
        .await;
    assert_bad_request(&refused, "mood");
    // Nothing was changed.
    let me = kim.get("/api/me").await.body;
    assert_eq!(me["preferences"]["display_variants"], json!(["ja-Latn"]));
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn unauthenticated_requests_are_refused(pool: PgPool) {
    let mut nobody = Browser::new(support::app(pool.clone(), Auth::default()));
    let me = nobody.get("/api/me").await;
    assert_eq!(me.status, StatusCode::UNAUTHORIZED);
    let changed = nobody
        .patch(
            "/api/me/preferences",
            json!({"display_variants": ["ja-Latn"]}),
        )
        .await;
    assert_eq!(changed.status, StatusCode::UNAUTHORIZED);
    assert_eq!(changed.body["code"], "unauthenticated");
}

fn urlencode(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

async fn preview(browser: &mut Browser, text: Value) -> Response {
    browser.post("/api/texts/preview", Some(text)).await
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_text_preview_shows_the_form_the_user_would_see(pool: PgPool) {
    let mut kim = signed_in(&pool, "kim").await;
    prefer(&mut kim, json!(["ja-Latn", "*-Latn"])).await;

    // The preferred Variant, sorted and normalised like a saved Text.
    let shown = preview(
        &mut kim,
        json!({"original": "東京", "variants": [
            {"tag": "ja-Latn", "value": " Tōkyō "},
            {"tag": "en", "value": "Tokyo"},
        ]}),
    )
    .await;
    assert_ok(&shown);
    assert_eq!(
        shown.body["display"],
        json!({"value": "Tōkyō", "tag": "ja-Latn"})
    );
    assert_eq!(shown.body["variants"][0]["tag"], "en");
    // Without it, the wildcard picks English, which is Latin by default.
    let shown = preview(
        &mut kim,
        json!({"original": "東京", "variants": [{"tag": "en", "value": "Tokyo"}]}),
    )
    .await;
    assert_eq!(
        shown.body["display"],
        json!({"value": "Tokyo", "tag": "en"})
    );
    // Nothing that matches: the Original.
    let shown = preview(&mut kim, json!({"original": "東京"})).await;
    assert_eq!(shown.body["display"], json!({"value": "東京", "tag": null}));

    // Refused as a save would be.
    let refused = preview(
        &mut kim,
        json!({"original": "東京", "variants": [
            {"tag": "en", "value": "Tokyo"},
            {"tag": "en", "value": "Edo"},
        ]}),
    )
    .await;
    assert_eq!(
        refused.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        refused.body
    );
    assert_bad_request(&preview(&mut kim, json!({"original": " "})).await, "");

    // Only for someone signed in.
    let mut stranger = Browser::new(support::app(pool.clone(), Auth::default()));
    let response = stranger
        .post("/api/texts/preview", Some(json!({"original": "東京"})))
        .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
}

/// The preferences that may be unset, as `/api/me` has them.
fn choices(preferences: &Value) -> Value {
    let mut choices = preferences.as_object().unwrap().clone();
    for other in ["display_variants", "list_views", "accent"] {
        choices.remove(other).unwrap();
    }
    Value::Object(choices)
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn how_the_web_app_looks_and_reads_follows_the_user(pool: PgPool) {
    let mut kim = signed_in(&pool, "kim").await;
    // Nothing is chosen until they choose, whatever else they save.
    let me = prefer(&mut kim, json!(["ja-Latn"])).await;
    assert_eq!(choices(&me.body), json!({}));

    let all = json!({
        "theme": "system",
        "user_names": "username",
        "time_display": "absolute",
        "time_zone": "America/Argentina/Buenos_Aires",
        "format_locale": "en-GB",
        "time_locale": "fi-u-hc-h23",
        "page_size": 100,
    });
    let saved = kim.patch("/api/me/preferences", all.clone()).await;
    assert_ok(&saved);
    assert_eq!(choices(&saved.body), all);

    // One changes and one is cleared; the rest stay, and so does an earlier
    // preference. Tags come back canonical.
    let changed = kim
        .patch(
            "/api/me/preferences",
            json!({"theme": null, "format_locale": "EN-us"}),
        )
        .await;
    assert_ok(&changed);
    let now = json!({
        "user_names": "username",
        "time_display": "absolute",
        "time_zone": "America/Argentina/Buenos_Aires",
        "format_locale": "en-US",
        "time_locale": "fi-u-hc-h23",
        "page_size": 100,
    });
    assert_eq!(choices(&changed.body), now);
    assert_eq!(changed.body["display_variants"], json!(["ja-Latn"]));

    // Another device sees them, with a session or a token; another User
    // doesn't.
    let mut elsewhere = signed_in(&pool, "kim").await;
    let me = elsewhere.get("/api/me").await.body;
    assert_eq!(choices(&me["preferences"]), now);
    let mut lee = signed_in(&pool, "lee").await;
    let me = lee.get("/api/me").await.body;
    assert_eq!(choices(&me["preferences"]), json!({}));

    // `null` clears each.
    let cleared = kim
        .patch(
            "/api/me/preferences",
            json!({"theme": null, "user_names": null, "time_display": null, "time_zone": null,
                   "format_locale": null, "time_locale": null, "page_size": null}),
        )
        .await;
    assert_ok(&cleared);
    assert_eq!(choices(&cleared.body), json!({}));
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_malformed_choice_is_refused_by_name(pool: PgPool) {
    let mut kim = signed_in(&pool, "kim").await;
    let saved = kim
        .patch("/api/me/preferences", json!({"time_zone": "UTC"}))
        .await;
    assert_ok(&saved);
    for (field, value) in [
        ("theme", json!("sepia")),
        ("user_names", json!("nickname")),
        ("time_display", json!("fuzzy")),
        ("time_zone", json!("")),
        ("time_zone", json!("+02:00")),
        ("time_zone", json!("Europe/")),
        ("time_zone", json!("Europe/Hel sinki")),
        ("format_locale", json!("")),
        ("format_locale", json!("en_GB")),
        ("time_locale", json!("english please")),
        ("page_size", json!(0)),
        ("page_size", json!(201)),
    ] {
        // Beside a good one, which isn't saved either.
        let mut change = json!({"accent": "teal"});
        change[field] = value;
        let refused = kim.patch("/api/me/preferences", change).await;
        assert_bad_request(&refused, field);
    }
    let me = kim.get("/api/me").await.body;
    assert_eq!(choices(&me["preferences"]), json!({"time_zone": "UTC"}));
    assert_eq!(me["preferences"]["accent"], "orange");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_stored_choice_this_version_does_not_know_is_unset(pool: PgPool) {
    let mut kim = signed_in(&pool, "kim").await;
    sqlx::query(
        "UPDATE users SET theme = 'sepia', user_names = 'nickname', time_display = 'fuzzy', \
         time_zone = '+02:00', \
         format_locale = 'en_GB', time_locale = 'fi', page_size = 1000",
    )
    .execute(&pool)
    .await
    .unwrap();
    let me = kim.get("/api/me").await.body;
    assert_eq!(choices(&me["preferences"]), json!({"time_locale": "fi"}));
    // It stays stored, for the version that does, until it is replaced.
    let saved = kim
        .patch("/api/me/preferences", json!({"page_size": 25}))
        .await;
    assert_eq!(
        choices(&saved.body),
        json!({"time_locale": "fi", "page_size": 25})
    );
    let theme: Option<String> = sqlx::query_scalar("SELECT theme FROM users")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(theme.as_deref(), Some("sepia"));
}

/// JSON inside JSON, `layers` deep, under the key serde_json keeps its own raw
/// values in: each layer's text is parsed as a document of its own, whose
/// depth its limit counted afresh (RUSTSEC-2026-0650).
fn raw_value_bomb(layers: usize) -> String {
    let (open, close) = ("[".repeat(120), "]".repeat(120));
    (0..layers).fold("1".to_owned(), |nested, _| {
        let text = format!("{open}{nested}{close}")
            .replace('\\', "\\u005c")
            .replace('"', "\\u0022");
        format!(r#"{{"$serde_json::private::RawValue":"{text}"}}"#)
    })
}

#[sqlx::test]
async fn a_body_made_to_overflow_the_stack_is_only_refused(pool: PgPool) {
    // One such request from any User stopped the whole server (#1389).
    let mut kim = signed_in(&pool, "kim").await;
    let body = format!(
        r#"{{"list_views": {{"copies": {{"filters": {{"version": 1, "values": {{"q": {}}}}}}}}}}}"#,
        raw_value_bomb(100)
    );
    let refused = kim
        .send_raw(
            Request::patch("/api/me/preferences").header("content-type", "application/json"),
            Body::from(body),
        )
        .await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    assert_ok(&kim.get("/api/me").await);
}
