//! Personal API tokens (`/api/me/tokens`), and the admin command line
//! (`discurator-server users …` and `tokens …`).

use crate::support;

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use discurator_server::{
    admin::{self, Command, TokensCommand, UsersCommand},
    agents,
    auth::{self, Auth, Identity, User, session},
    openapi_json, personal_tokens,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{Browser, Response};

async fn user(pool: &PgPool, subject: &str, email: Option<&str>) -> User {
    auth::sign_in(
        pool,
        &Identity {
            issuer: "https://idp.example.test".to_owned(),
            subject: subject.to_owned(),
            name: format!("User {subject}"),
            email: email.map(str::to_owned),
        },
    )
    .await
    .unwrap()
}

/// A browser with `user`'s session.
async fn browser(pool: &PgPool, user: &User) -> Browser {
    let token = session::create(pool, user.id, support::SESSION_LIFETIME)
        .await
        .unwrap();
    let mut browser = anonymous(pool);
    browser.cookies.insert(session::COOKIE.to_owned(), token);
    browser
}

/// A client with no cookies, like a script.
fn anonymous(pool: &PgPool) -> Browser {
    Browser::new(support::app(pool.clone(), Auth::default()))
}

/// Make a token named `name` and return the response's body:
/// `{personal_token, token}`.
async fn create(browser: &mut Browser, name: &str) -> Value {
    let response = browser
        .post("/api/me/tokens", Some(json!({ "name": name })))
        .await;
    assert_eq!(response.status, StatusCode::CREATED, "{:?}", response.body);
    response.body
}

/// `method uri` with `Authorization: Bearer <token>` and an optional JSON
/// body.
async fn with_token(
    client: &mut Browser,
    method: &str,
    uri: &str,
    token: &str,
    json: Option<Value>,
) -> Response {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {token}"));
    match json {
        Some(json) => {
            let request = request.header(header::CONTENT_TYPE, "application/json");
            client.send(request, Body::from(json.to_string())).await
        }
        None => client.send(request, Body::empty()).await,
    }
}

fn assert_error(response: &Response, status: StatusCode, code: &str) {
    assert_eq!(response.status, status, "{:?}", response.body);
    assert_eq!(response.body["code"], code, "{:?}", response.body);
}

fn assert_invalid_token(response: &Response) {
    assert_error(response, StatusCode::UNAUTHORIZED, "unauthenticated");
    assert_eq!(response.headers[header::WWW_AUTHENTICATE], "Bearer");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_token_authenticates_as_its_user_until_revoked(pool: PgPool) {
    let kim = user(&pool, "kim", None).await;
    let mut browser = browser(&pool, &kim).await;

    let created = create(&mut browser, "  backup script ").await;
    let token = created["token"].as_str().unwrap().to_owned();
    assert!(token.starts_with("dsp_"), "{token}");
    let personal_token = &created["personal_token"];
    let id = personal_token["id"].as_i64().unwrap();
    assert_eq!(personal_token["name"], "backup script");
    assert_eq!(personal_token["last_used_at"], Value::Null);

    // A script with only the token is Kim, everywhere a session would be.
    let mut script = anonymous(&pool);
    let me = script.get_with_token("/api/me", &token).await;
    assert_eq!(me.status, StatusCode::OK, "{:?}", me.body);
    assert_eq!(me.body["id"], kim.id);
    assert_eq!(me.body["is_admin"], false);
    let preferences = with_token(
        &mut script,
        "PATCH",
        "/api/me/preferences",
        &token,
        Some(json!({"display_variants": ["ja-Latn"]})),
    )
    .await;
    assert_eq!(preferences.status, StatusCode::OK, "{:?}", preferences.body);
    assert_eq!(
        script.get_with_token("/api/agents", &token).await.status,
        StatusCode::OK
    );

    // The list shows it used, and never the token itself.
    let list = browser.get("/api/me/tokens").await;
    assert_eq!(list.status, StatusCode::OK);
    let tokens = list.body.as_array().unwrap();
    assert_eq!(tokens.len(), 1);
    assert_eq!(tokens[0]["id"], id);
    assert!(tokens[0]["last_used_at"].is_string(), "{:?}", tokens[0]);
    assert!(!list.body.to_string().contains(&token[4..]));
    let listed_by_token = script.get_with_token("/api/me/tokens", &token).await;
    assert_eq!(listed_by_token.body, list.body);

    // Revoking it stops it at once.
    let revoked = browser.delete(&format!("/api/me/tokens/{id}")).await;
    assert_eq!(revoked.status, StatusCode::NO_CONTENT);
    assert_invalid_token(&script.get_with_token("/api/me", &token).await);
    assert_error(
        &browser.delete(&format!("/api/me/tokens/{id}")).await,
        StatusCode::NOT_FOUND,
        "not_found",
    );
    assert_eq!(browser.get("/api/me/tokens").await.body, json!([]));
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_token_can_revoke_itself_but_not_make_more(pool: PgPool) {
    let kim = user(&pool, "kim", None).await;
    let mut browser = browser(&pool, &kim).await;
    let created = create(&mut browser, "laptop").await;
    let token = created["token"].as_str().unwrap();
    let id = created["personal_token"]["id"].as_i64().unwrap();
    let mut script = anonymous(&pool);

    let refused = with_token(
        &mut script,
        "POST",
        "/api/me/tokens",
        token,
        Some(json!({"name": "another"})),
    )
    .await;
    assert_error(&refused, StatusCode::FORBIDDEN, "forbidden");
    assert_eq!(
        browser
            .get("/api/me/tokens")
            .await
            .body
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let revoked = with_token(
        &mut script,
        "DELETE",
        &format!("/api/me/tokens/{id}"),
        token,
        None,
    )
    .await;
    assert_eq!(revoked.status, StatusCode::NO_CONTENT, "{:?}", revoked.body);
    assert_invalid_token(&script.get_with_token("/api/me", token).await);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn names_are_checked_and_unique_per_user(pool: PgPool) {
    let kim = user(&pool, "kim", None).await;
    let alex = user(&pool, "alex", None).await;
    let mut kims = browser(&pool, &kim).await;
    let mut alexs = browser(&pool, &alex).await;

    create(&mut kims, "Backup").await;
    let taken = kims
        .post("/api/me/tokens", Some(json!({"name": "backup "})))
        .await;
    assert_error(&taken, StatusCode::CONFLICT, "conflict");
    // Another User's names are their own.
    create(&mut alexs, "backup").await;
    for bad in [
        json!({"name": "  "}),
        json!({"name": "x".repeat(101)}),
        json!({}),
    ] {
        let response = kims.post("/api/me/tokens", Some(bad.clone())).await;
        assert_error(&response, StatusCode::BAD_REQUEST, "bad_request");
    }

    let names = |body: &Value| -> Vec<String> {
        body.as_array()
            .unwrap()
            .iter()
            .map(|token| token["name"].as_str().unwrap().to_owned())
            .collect()
    };
    create(&mut kims, "always-on").await;
    assert_eq!(
        names(&kims.get("/api/me/tokens").await.body),
        ["always-on", "Backup"]
    );
    assert_eq!(names(&alexs.get("/api/me/tokens").await.body), ["backup"]);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn only_ones_own_tokens_can_be_revoked(pool: PgPool) {
    let kim = user(&pool, "kim", None).await;
    let alex = user(&pool, "alex", None).await;
    let mut kims = browser(&pool, &kim).await;
    let mut alexs = browser(&pool, &alex).await;
    let created = create(&mut kims, "backup").await;
    let id = created["personal_token"]["id"].as_i64().unwrap();

    assert_error(
        &alexs.delete(&format!("/api/me/tokens/{id}")).await,
        StatusCode::NOT_FOUND,
        "not_found",
    );
    let me = anonymous(&pool)
        .get_with_token("/api/me", created["token"].as_str().unwrap())
        .await;
    assert_eq!(me.body["id"], kim.id);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_bad_bearer_token_is_refused_even_beside_a_session(pool: PgPool) {
    let kim = user(&pool, "kim", None).await;
    let mut browser = browser(&pool, &kim).await;
    let agent = agents::TOKEN.generate().token.into_string();
    let unknown = personal_tokens::TOKEN.generate().token.into_string();
    for token in ["garbage", agent.as_str(), unknown.as_str()] {
        // The session cookie goes along too, and is ignored.
        assert_invalid_token(&browser.get_with_token("/api/me", token).await);
    }
    // Without a token, the session works as ever.
    assert_eq!(browser.get("/api/me").await.status, StatusCode::OK);
    // And without either, the answer is the session's 401.
    let anonymous = anonymous(&pool).get("/api/me/tokens").await;
    assert_error(&anonymous, StatusCode::UNAUTHORIZED, "unauthenticated");
    assert!(!anonymous.headers.contains_key(header::WWW_AUTHENTICATE));
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn deleting_a_user_deletes_their_tokens(pool: PgPool) {
    let kim = user(&pool, "kim", None).await;
    let created = create(&mut browser(&pool, &kim).await, "backup").await;
    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(kim.id)
        .execute(&pool)
        .await
        .unwrap();
    assert_invalid_token(
        &anonymous(&pool)
            .get_with_token("/api/me", created["token"].as_str().unwrap())
            .await,
    );
}

/// Run an admin command and return what it printed.
async fn run(pool: &PgPool, command: Command) -> anyhow::Result<String> {
    let mut out = Vec::new();
    admin::execute(pool, command, &mut out).await?;
    Ok(String::from_utf8(out).unwrap())
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_command_line_promotes_and_demotes_users(pool: PgPool) {
    let kim = user(&pool, "kim", Some("Kim@Example.test")).await;
    user(&pool, "alex", None).await;
    let mut browser = browser(&pool, &kim).await;
    assert_eq!(browser.get("/api/me").await.body["is_admin"], false);

    // By email address, ignoring case.
    let promote = |user: &str| {
        Command::Users(UsersCommand::Promote {
            user: user.to_owned(),
        })
    };
    let printed = run(&pool, promote("kim@example.TEST")).await.unwrap();
    assert_eq!(
        printed,
        format!("User kim (#{}) is now an Administrator.\n", kim.id)
    );
    assert_eq!(browser.get("/api/me").await.body["is_admin"], true);
    let printed = run(&pool, promote(&kim.id.to_string())).await.unwrap();
    assert_eq!(
        printed,
        format!("User kim (#{}) was already an Administrator.\n", kim.id)
    );

    let listed = run(&pool, Command::Users(UsersCommand::List))
        .await
        .unwrap();
    let lines: Vec<&str> = listed.lines().collect();
    assert_eq!(lines.len(), 3, "{listed}");
    assert!(lines[0].starts_with("ID  NAME"), "{listed}");
    assert!(
        lines[1].contains("User kim")
            && lines[1].contains("Kim@Example.test")
            && lines[1].contains("command line"),
        "{listed}"
    );
    assert!(
        lines[2].contains("User alex") && lines[2].contains(" no "),
        "{listed}"
    );

    let demote = Command::Users(UsersCommand::Demote {
        user: kim.id.to_string(),
    });
    let printed = run(&pool, demote).await.unwrap();
    assert_eq!(
        printed,
        format!("User kim (#{}) is no longer an Administrator.\n", kim.id)
    );
    assert_eq!(browser.get("/api/me").await.body["is_admin"], false);

    for nobody in ["nobody@example.test", "999999"] {
        let error = run(&pool, promote(nobody)).await.unwrap_err().to_string();
        assert_eq!(error, format!("there is no User {nobody}"));
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_email_address_shared_by_two_users_names_neither(pool: PgPool) {
    let first = user(&pool, "kim", Some("family@example.test")).await;
    let second = user(&pool, "alex", Some("Family@example.test")).await;
    let command = Command::Users(UsersCommand::Promote {
        user: "family@example.test".to_owned(),
    });
    let error = run(&pool, command).await.unwrap_err().to_string();
    assert!(
        error.contains(&format!("ids {}, {}", first.id, second.id)),
        "{error}"
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_command_line_lists_and_revokes_tokens(pool: PgPool) {
    let kim = user(&pool, "kim", Some("kim@example.test")).await;
    let alex = user(&pool, "alex", None).await;
    let mut kims = browser(&pool, &kim).await;
    let mut alexs = browser(&pool, &alex).await;
    let backup = create(&mut kims, "backup").await;
    let laptop = create(&mut kims, "laptop").await;
    let alexs_token = create(&mut alexs, "phone").await;
    let id = |body: &Value| body["personal_token"]["id"].as_i64().unwrap();
    let secret = |body: &Value| body["token"].as_str().unwrap().to_owned();

    let all = run(&pool, Command::Tokens(TokensCommand::List { user: None }))
        .await
        .unwrap();
    assert_eq!(all.lines().count(), 4, "{all}");
    for created in [&backup, &laptop, &alexs_token] {
        // Listed, but never the token itself.
        assert!(!all.contains(&secret(created)[4..]), "{all}");
    }
    let kims_list = run(
        &pool,
        Command::Tokens(TokensCommand::List {
            user: Some("kim@example.test".to_owned()),
        }),
    )
    .await
    .unwrap();
    assert_eq!(kims_list.lines().count(), 3, "{kims_list}");
    assert!(
        kims_list.contains("backup") && !kims_list.contains("phone"),
        "{kims_list}"
    );

    // One token, whoever's it is.
    let printed = run(
        &pool,
        Command::Tokens(TokensCommand::Revoke {
            id: Some(id(&backup)),
            user: None,
        }),
    )
    .await
    .unwrap();
    assert_eq!(
        printed,
        format!(
            "Revoked token {} (\"backup\") of User kim (#{}).\n",
            id(&backup),
            kim.id
        )
    );
    let mut script = anonymous(&pool);
    assert_invalid_token(&script.get_with_token("/api/me", &secret(&backup)).await);
    assert_eq!(
        script
            .get_with_token("/api/me", &secret(&laptop))
            .await
            .status,
        StatusCode::OK
    );
    let error = run(
        &pool,
        Command::Tokens(TokensCommand::Revoke {
            id: Some(id(&backup)),
            user: None,
        }),
    )
    .await
    .unwrap_err()
    .to_string();
    assert_eq!(error, format!("there is no API token {}", id(&backup)));

    // Every token of one User.
    let printed = run(
        &pool,
        Command::Tokens(TokensCommand::Revoke {
            id: None,
            user: Some(kim.id.to_string()),
        }),
    )
    .await
    .unwrap();
    assert_eq!(
        printed,
        format!("Revoked 1 token of User kim (#{}).\n", kim.id)
    );
    assert_invalid_token(&script.get_with_token("/api/me", &secret(&laptop)).await);
    assert_eq!(
        script
            .get_with_token("/api/me", &secret(&alexs_token))
            .await
            .status,
        StatusCode::OK
    );
}

/// Every POST route that changes something, as the OpenAPI document names
/// it. With [`READING_POSTS`], every POST in the document is one or the
/// other.
const CHANGING_POSTS: [&str; 98] = [
    "/api/agents",
    "/api/agents/{id}/token",
    "/api/artists",
    "/api/artists/delete",
    "/api/artists/{id}/merge",
    "/api/artists/{id}/variants",
    "/api/auth/device/allow",
    "/api/auth/device/token",
    "/api/auth/logout",
    "/api/auth/password",
    "/api/auth/setup",
    "/api/change-sets/{id}/undo",
    "/api/collections",
    "/api/collections/{id}/discogs/conflicts/resolve",
    "/api/collections/{id}/discogs/folder-mappings/apply",
    "/api/collections/{id}/discogs/import",
    "/api/collections/{id}/discogs/pull",
    "/api/collections/{id}/discogs/refresh",
    "/api/collections/{id}/suggested-copies/accept",
    "/api/copies",
    "/api/copies/add",
    "/api/copies/delete",
    "/api/copies/{id}/discogs-push",
    "/api/copies/{id}/photos",
    "/api/discogs-pushes/{id}/retry",
    "/api/drive-offsets/fetch",
    "/api/drives/{id}/detect",
    "/api/drives/{id}/eject",
    "/api/drives/{id}/load",
    "/api/holdings/{id}/fix-tags",
    "/api/holdings/{id}/rename",
    "/api/holdings/{id}/replay-gain",
    "/api/holdings/{id}/verify",
    "/api/jobs",
    "/api/jobs/{id}/cancel",
    "/api/jobs/{id}/execute",
    "/api/jobs/{id}/retry",
    "/api/fill-in-pull",
    "/api/fill-in-pull/cancel",
    "/api/fill-in-pull/resume",
    "/api/link-search",
    "/api/link-search/cancel",
    "/api/link-search/resume",
    "/api/locations",
    "/api/me/discogs/connect",
    "/api/me/tokens",
    "/api/media-libraries",
    "/api/media-libraries/{id}/trash/empty",
    "/api/media-libraries/{id}/resume",
    "/api/media-libraries/{id}/try-again",
    "/api/media-libraries/{id}/follow-dry-run",
    "/api/media-libraries/{id}/follow-dry-run/confirm",
    "/api/media-libraries/{id}/restores",
    "/api/media-libraries/{id}/stop-following",
    "/api/media-libraries/{id}/forget",
    "/api/media-libraries/{id}/scans",
    "/api/media-libraries/{id}/found-albums/confirm",
    "/api/media-libraries/{id}/found-albums/choose",
    "/api/media-libraries/{id}/found-albums/match",
    "/api/found-albums/{id}/confirm",
    "/api/found-albums/{id}/ignore",
    "/api/found-albums/{id}/unignore",
    "/api/found-albums/{id}/match",
    "/api/media-libraries/{id}/bulk-jobs",
    "/api/bulk-jobs/{id}/execute",
    "/api/bulk-jobs/{id}/cancel",
    "/api/transfers/{id}/retry",
    "/api/transfers/{id}/cancel",
    "/api/holdings/{id}/check-rips",
    "/api/releases",
    "/api/releases/delete",
    "/api/releases/import",
    "/api/releases/{id}/image-sources/{source}",
    "/api/releases/{id}/images",
    "/api/releases/{id}/pull/{source}",
    "/api/releases/{id}/pull",
    "/api/artists/{id}/pull",
    "/api/releases/{id}/snapshots",
    "/api/artists/{id}/snapshots",
    "/api/rip-sessions/{id}/cancel",
    "/api/rip-sessions/{id}/start",
    "/api/rips/{id}/discard",
    "/api/rips/{id}/finish",
    "/api/suggested-links/link-strong",
    "/api/suggested-links/{id}/candidate",
    "/api/suggested-links/{id}/link",
    "/api/suggested-links/{id}/search",
    "/api/suggested-merges/merge",
    "/api/suggested-merges/search",
    "/api/suggested-merges/{id}/dismiss",
    "/api/suggested-merges/{id}/undismiss",
    "/api/user-groups",
    "/api/me/identity-provider",
    "/api/me/two-factor",
    "/api/me/two-factor/confirm",
    "/api/me/two-factor/turn-off",
    "/api/users",
    "/api/users/{id}/password",
];

/// Make a token with `scopes` (`{api?, mcp?, read_only?}`) and return its
/// secret.
async fn create_scoped(browser: &mut Browser, name: &str, scopes: Value) -> String {
    let mut body = scopes;
    body["name"] = json!(name);
    let response = browser.post("/api/me/tokens", Some(body)).await;
    assert_eq!(response.status, StatusCode::CREATED, "{:?}", response.body);
    response.body["token"].as_str().unwrap().to_owned()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_token_is_for_the_api_alone_unless_asked(pool: PgPool) {
    let kim = user(&pool, "kim", None).await;
    let mut browser = browser(&pool, &kim).await;
    let created = create(&mut browser, "script").await;
    let scopes = |token: &Value| {
        (
            token["api"].clone(),
            token["mcp"].clone(),
            token["read_only"].clone(),
        )
    };
    assert_eq!(
        scopes(&created["personal_token"]),
        (json!(true), json!(false), json!(false))
    );

    let both = browser
        .post(
            "/api/me/tokens",
            Some(json!({"name": "agent", "mcp": true, "read_only": true})),
        )
        .await;
    assert_eq!(both.status, StatusCode::CREATED, "{:?}", both.body);
    assert_eq!(
        scopes(&both.body["personal_token"]),
        (json!(true), json!(true), json!(true))
    );

    // The list carries them too.
    let list = browser.get("/api/me/tokens").await.body;
    let listed: Vec<_> = list.as_array().unwrap().iter().map(scopes).collect();
    assert_eq!(
        listed,
        [
            (json!(true), json!(true), json!(true)),
            (json!(true), json!(false), json!(false)),
        ]
    );

    // Neither scope is no token at all.
    let neither = browser
        .post(
            "/api/me/tokens",
            Some(json!({"name": "nothing", "api": false})),
        )
        .await;
    assert_error(&neither, StatusCode::BAD_REQUEST, "bad_request");
    assert!(
        neither.body["message"]
            .as_str()
            .unwrap()
            .contains("API and MCP"),
        "{:?}",
        neither.body
    );
    assert_eq!(browser.get("/api/me/tokens").await.body, list);
}

/// A token made before scopes existed is for the REST API only.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn tokens_from_before_scopes_are_api_only(pool: PgPool) {
    let kim = user(&pool, "kim", None).await;
    let issued = personal_tokens::TOKEN.generate();
    sqlx::query("INSERT INTO personal_tokens (user_id, name, token_hash) VALUES ($1, 'old', $2)")
        .bind(kim.id)
        .bind(issued.hash.as_bytes().to_vec())
        .execute(&pool)
        .await
        .unwrap();
    let listed = personal_tokens::list(&pool, kim.id).await.unwrap();
    assert_eq!(listed[0].scopes(), personal_tokens::Scopes::API);
    let mut script = anonymous(&pool);
    let me = script
        .get_with_token("/api/me", issued.token.expose())
        .await;
    assert_eq!(me.status, StatusCode::OK, "{:?}", me.body);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_token_without_the_api_scope_is_refused_on_every_rest_route(pool: PgPool) {
    let kim = user(&pool, "kim", None).await;
    let mut browser = browser(&pool, &kim).await;
    let token = create_scoped(&mut browser, "mcp only", json!({"api": false, "mcp": true})).await;
    let mut script = anonymous(&pool);
    for (method, uri, body) in [
        ("GET", "/api/me", None),
        ("GET", "/api/copies", None),
        ("POST", "/api/texts/preview", Some(json!({"original": "x"}))),
        (
            "PATCH",
            "/api/me/preferences",
            Some(json!({"display_variants": []})),
        ),
    ] {
        let refused = with_token(&mut script, method, uri, &token, body).await;
        assert_error(&refused, StatusCode::FORBIDDEN, "forbidden");
        assert_eq!(refused.body["message"], auth::NOT_FOR_API, "{method} {uri}");
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_read_only_token_only_reads(pool: PgPool) {
    let kim = user(&pool, "kim", None).await;
    let mut browser = browser(&pool, &kim).await;
    let token = create_scoped(&mut browser, "reader", json!({"read_only": true})).await;
    let mut script = anonymous(&pool);

    for uri in ["/api/me", "/api/copies", "/api/me/tokens"] {
        let read = with_token(&mut script, "GET", uri, &token, None).await;
        assert_eq!(read.status, StatusCode::OK, "{uri}: {:?}", read.body);
    }
    let head = with_token(&mut script, "HEAD", "/api/me", &token, None).await;
    assert_eq!(head.status, StatusCode::OK);

    for (method, uri, body) in [
        (
            "PATCH",
            "/api/me/preferences",
            Some(json!({"display_variants": []})),
        ),
        ("PUT", "/api/releases/1", Some(json!({}))),
        ("POST", "/api/collections", Some(json!({"name": "Shelf"}))),
        ("DELETE", "/api/me/tokens/1", None),
    ] {
        let refused = with_token(&mut script, method, uri, &token, body).await;
        assert_error(&refused, StatusCode::FORBIDDEN, "forbidden");
        assert_eq!(refused.body["message"], auth::READ_ONLY, "{method} {uri}");
    }
    assert_eq!(
        browser.get("/api/collections").await.body,
        json!([]),
        "nothing was made"
    );

    // The POSTs that only read get past the check: they answer as they
    // would a session.
    for uri in auth::READING_POSTS {
        let response = with_token(&mut script, "POST", uri, &token, Some(json!({}))).await;
        assert_ne!(
            response.body["message"],
            auth::READ_ONLY,
            "{uri}: {:?}",
            response.body
        );
        let by_session = browser.post(uri, Some(json!({}))).await;
        assert_eq!(
            response.status, by_session.status,
            "{uri}: {:?}",
            response.body
        );
    }
}

/// A new POST route has to be classed as reading or changing, so one that
/// changes something can't reach a Read-only token by being forgotten.
#[test]
fn every_post_is_classed_as_reading_or_changing() {
    let spec: Value = serde_json::from_str(&openapi_json()).unwrap();
    let posts: Vec<&str> = spec["paths"]
        .as_object()
        .unwrap()
        .iter()
        .filter(|(_, operations)| operations.get("post").is_some())
        .map(|(path, _)| path.as_str())
        .collect();
    for path in &posts {
        let reading = auth::READING_POSTS.contains(path);
        let changing = CHANGING_POSTS.contains(path);
        assert!(
            reading != changing,
            "POST {path} must be in exactly one of auth::READING_POSTS (it only reads) and \
             CHANGING_POSTS here (it changes something)"
        );
    }
    for path in auth::READING_POSTS.iter().chain(&CHANGING_POSTS) {
        assert!(
            posts.contains(path),
            "POST {path} isn't in the OpenAPI document"
        );
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_command_line_makes_tokens(pool: PgPool) {
    let kim = user(&pool, "kim", Some("kim@example.test")).await;
    let create = |name: &str, mcp: bool, no_api: bool, read_only: bool| {
        Command::Tokens(TokensCommand::Create {
            user: "kim@example.test".to_owned(),
            name: name.to_owned(),
            mcp,
            no_api,
            read_only,
        })
    };
    let printed = run(&pool, create("local agent", true, true, true))
        .await
        .unwrap();
    let token = printed
        .lines()
        .find(|line| line.starts_with("dsp_"))
        .unwrap_or_else(|| panic!("{printed}"))
        .to_owned();
    assert!(
        printed.starts_with("Made token ") && printed.contains("(\"local agent\", MCP, Read-only)"),
        "{printed}"
    );
    let tokens = personal_tokens::list(&pool, kim.id).await.unwrap();
    assert_eq!(
        tokens[0].scopes(),
        personal_tokens::Scopes {
            api: false,
            mcp: true,
            read_only: true
        }
    );
    // It is a real token, held to its scopes.
    let refused = anonymous(&pool).get_with_token("/api/me", &token).await;
    assert_eq!(refused.body["message"], auth::NOT_FOR_API);

    let list = run(&pool, Command::Tokens(TokensCommand::List { user: None }))
        .await
        .unwrap();
    assert!(list.lines().next().unwrap().contains("SCOPES"), "{list}");
    assert!(list.contains("MCP, Read-only"), "{list}");

    let neither = run(&pool, create("nothing", false, true, false))
        .await
        .unwrap_err()
        .to_string();
    assert!(neither.contains("API and MCP"), "{neither}");
    let taken = run(&pool, create("Local Agent", false, false, false))
        .await
        .unwrap_err()
        .to_string();
    assert!(taken.contains("already have a token"), "{taken}");
}
