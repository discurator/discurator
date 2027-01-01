//! `discurator-server adopt-copy` (`adopt.rs`): a database with Users of
//! another issuer, their sessions and personal API tokens, Agents, a
//! Collection linked to Discogs with a push waiting, jobs and a Rip session
//! in flight, adopted as this instance's; and the refusals.

use crate::support;

use axum::{Router, http::StatusCode};
use discurator_server::{
    adopt::{self, Adopted, Refused},
    auth::{self, Identity, session},
    discogs,
    secret_key::SecretKey,
    users,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{
    Browser, Response,
    fake_discogs::{FakeDiscogs, TOKEN, USERNAME},
};

/// The instance the database was copied from.
const PRODUCTION: &str = "https://auth.example.test/application/o/discurator/";
/// This one.
const DEV: &str = "https://auth.example.test/application/o/discurator-dev/";
/// Rage #2, one CD.
const RAGE: i64 = 1516285;

fn assert_status(response: &Response, status: StatusCode) {
    assert_eq!(response.status, status, "{:?}", response.body);
}

fn identity(issuer: &str, name: &str) -> Identity {
    Identity {
        issuer: issuer.to_owned(),
        subject: format!("sub-{}", name.to_lowercase()),
        name: name.to_owned(),
        email: Some(format!("{}@example.test", name.to_lowercase())),
    }
}

/// `name` signed in through `issuer`, with a session in `app`.
async fn sign_in(pool: &PgPool, app: &Router, issuer: &str, name: &str) -> (i64, Browser) {
    let user = auth::sign_in(pool, &identity(issuer, name)).await.unwrap();
    let session = session::create(pool, user.id, support::SESSION_LIFETIME)
        .await
        .unwrap();
    let mut browser = Browser::new(app.clone());
    browser.cookies.insert(session::COOKIE.to_owned(), session);
    (user.id, browser)
}

/// What production had: Kim (an Administrator) with a session and a personal
/// API token, a Collection linked to Discogs whose Copy's push is waiting, an
/// Agent with a library, a running, a queued and a planned job, and a Rip
/// session ripping in the Agent's Drive.
struct Production {
    kim: i64,
    browser: Browser,
    personal_token: String,
    agent_token: String,
    agent: i64,
    collection: i64,
    copy: i64,
    jobs: [i64; 3],
    rip_session: i64,
}

async fn production(pool: &PgPool, fake: &FakeDiscogs) -> Production {
    let state =
        support::state_with_discogs(pool.clone(), fake.client(), Some(SecretKey::generate()));
    let app = discurator_server::router(state);
    let (kim, mut browser) = sign_in(pool, &app, PRODUCTION, "Kim").await;
    users::set_admin(pool, kim, true).await.unwrap();

    let made = browser
        .post("/api/me/tokens", Some(json!({"name": "script"})))
        .await;
    assert_status(&made, StatusCode::CREATED);
    let personal_token = made.body["token"].as_str().unwrap().to_owned();

    let made = browser
        .post("/api/collections", Some(json!({"name": "Kim's CDs"})))
        .await;
    assert_status(&made, StatusCode::CREATED);
    let collection = made.body["id"].as_i64().unwrap();
    let linked = browser
        .put(
            &format!("/api/collections/{collection}/discogs"),
            json!({"token": TOKEN}),
        )
        .await;
    assert_status(&linked, StatusCode::OK);
    let release = browser
        .post(
            "/api/releases/import",
            Some(json!({"source": "discogs", "external_id": RAGE.to_string()})),
        )
        .await;
    assert_status(&release, StatusCode::CREATED);
    // Discogs refuses the add, so the push waits for its next attempt.
    fake.fail_writes(1, StatusCode::INTERNAL_SERVER_ERROR);
    let added = browser
        .post(
            "/api/copies",
            Some(json!({
                "collection_id": collection,
                "release_id": release.body["release"]["id"],
            })),
        )
        .await;
    assert_status(&added, StatusCode::CREATED);
    let copy = added.body["id"].as_i64().unwrap();
    waiting_push(&mut browser, copy).await;

    let made = browser
        .post(
            "/api/agents",
            Some(json!({"name": "ripper", "can_rip": true, "can_host_media_libraries": true})),
        )
        .await;
    assert_status(&made, StatusCode::CREATED);
    let agent = made.body["agent"]["id"].as_i64().unwrap();
    let agent_token = made.body["token"].as_str().unwrap().to_owned();
    sqlx::query!(
        "UPDATE agents SET allowed_library_roots = '{/srv/music}' WHERE id = $1",
        agent
    )
    .execute(pool)
    .await
    .unwrap();
    let made = browser
        .post(
            "/api/media-libraries",
            Some(json!({"name": "Music", "agent_id": agent, "root_path": "/srv/music"})),
        )
        .await;
    assert_status(&made, StatusCode::CREATED);
    let library = made.body["id"].as_i64().unwrap();
    let mut jobs = [0; 3];
    for job in &mut jobs {
        let made = browser
            .post(
                "/api/jobs",
                Some(json!({
                    "media_library_id": library,
                    "steps": [{"op": "write_sidecar", "path": "A/hello.txt",
                               "content": {"base64": "aGVsbG8K"}}],
                })),
            )
            .await;
        assert_status(&made, StatusCode::CREATED);
        *job = made.body["id"].as_i64().unwrap();
    }
    let [running, queued, _planned] = jobs;
    for job in [running, queued] {
        let executed = browser
            .post(&format!("/api/jobs/{job}/execute"), None)
            .await;
        assert_status(&executed, StatusCode::OK);
    }
    // As handing it out over the Agent's connection does.
    sqlx::query!(
        "UPDATE jobs SET state = 'running', started_at = now() WHERE id = $1",
        running
    )
    .execute(pool)
    .await
    .unwrap();

    let drive = sqlx::query_scalar!(
        "INSERT INTO drives (agent_id, identity, device, vendor, model)
         VALUES ($1, 'drive-1', '/dev/sr0', 'PLEXTOR', 'PX-716A') RETURNING id",
        agent
    )
    .fetch_one(pool)
    .await
    .unwrap();
    let rip_session = sqlx::query_scalar!(
        "INSERT INTO rip_sessions (drive_id, state, musicbrainz_id, toc, tracks)
         VALUES ($1, 'ripping', 'lwHl8fGzJyLXQR33ug60E8jhf4k-', '1 1 200000 150', '{1}')
         RETURNING id",
        drive
    )
    .fetch_one(pool)
    .await
    .unwrap();

    Production {
        kim,
        browser,
        personal_token,
        agent_token,
        agent,
        collection,
        copy,
        jobs,
        rip_session,
    }
}

/// The Copy's update push, once it waits for its next attempt.
async fn waiting_push(browser: &mut Browser, copy: i64) -> Value {
    for _ in 0..500 {
        let response = browser.get(&format!("/api/copies/{copy}")).await;
        assert_status(&response, StatusCode::OK);
        let update = response.body["discogs_pushes"][0].clone();
        if update["state"] == "pending" && !update["error"].is_null() {
            return update;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("the push never waited");
}

/// This instance: its own secret key, and pushing to Discogs off.
fn dev_app(pool: &PgPool, fake: &FakeDiscogs) -> Router {
    let discogs = discogs::Discogs::new(discogs::Settings {
        push: false,
        ..fake.settings()
    });
    discurator_server::router(support::state_with_discogs(
        pool.clone(),
        discogs,
        Some(SecretKey::generate()),
    ))
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_copy_of_production_is_safe_to_run_as_the_dev_instance(pool: PgPool) {
    let fake = FakeDiscogs::start().await;
    let mut prod = production(&pool, &fake).await;
    // Someone of another issuer, who stays as they were.
    auth::sign_in(&pool, &identity("https://other.example.test/", "Al"))
        .await
        .unwrap();
    // Kim's Discogs connection (#86), sealed with production's key, and a
    // connection under way.
    sqlx::query(
        "INSERT INTO discogs_connections (user_id, discogs_user_id, username, token, token_secret)
         VALUES ($1, 1, 'example-user', '\\x01'::bytea, '\\x02'::bytea)",
    )
    .bind(prod.kim)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO discogs_oauth_requests (token, user_id, secret) VALUES ('pending', $1, '\\x03'::bytea)",
    )
    .bind(prod.kim)
    .execute(&pool)
    .await
    .unwrap();

    let adopted = adopt::adopt(&pool, PRODUCTION, DEV).await.unwrap();
    assert_eq!(
        adopted,
        Adopted {
            users: 1,
            other_users: 1,
            sessions: 1,
            personal_tokens: 1,
            agents: 1,
            discogs_links: 1,
            discogs_connections: 1,
            discogs_pushes: 1,
            jobs_ended: 1,
            jobs_cancelled: 2,
            rip_sessions: 1,
            rip_sessions_ripping: 1,
        }
    );

    let left: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM discogs_connections), (SELECT count(*) FROM discogs_oauth_requests)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(left, (0, 0));

    let app = dev_app(&pool, &fake);
    let mut anyone = Browser::new(app.clone());
    // Production's session, personal API token and Agent token don't work.
    prod.browser = Browser {
        app: app.clone(),
        ..prod.browser
    };
    assert_status(&prod.browser.get("/api/me").await, StatusCode::UNAUTHORIZED);
    assert_status(
        &anyone.get_with_token("/api/me", &prod.personal_token).await,
        StatusCode::UNAUTHORIZED,
    );
    assert_status(
        &anyone
            .get_with_token("/api/agent/self", &prod.agent_token)
            .await,
        StatusCode::UNAUTHORIZED,
    );

    // Kim signs in through this instance's issuer, as herself.
    let (kim, mut browser) = sign_in(&pool, &app, DEV, "Kim").await;
    assert_eq!(kim, prod.kim);
    let me = browser.get("/api/me").await;
    assert_status(&me, StatusCode::OK);
    assert_eq!(me.body["discogs_push"], false);
    let collections = browser.get("/api/collections").await;
    assert_status(&collections, StatusCode::OK);
    assert!(
        collections.body.to_string().contains("Kim's CDs"),
        "{}",
        collections.body
    );

    // The Agent is disabled, with a token nobody has.
    let agent = browser.get(&format!("/api/agents/{}", prod.agent)).await;
    assert_status(&agent, StatusCode::OK);
    assert_eq!(agent.body["enabled"], false);

    // The link keeps its account, but can't use Discogs until relinked.
    let link = browser
        .get(&format!("/api/collections/{}/discogs", prod.collection))
        .await;
    assert_status(&link, StatusCode::OK);
    assert_eq!(link.body["account"]["username"], USERNAME);
    let refresh = browser
        .post(
            &format!("/api/collections/{}/discogs/refresh", prod.collection),
            None,
        )
        .await;
    assert_status(&refresh, StatusCode::CONFLICT);
    assert!(
        refresh.body["message"]
            .as_str()
            .unwrap()
            .contains("link the Collection again"),
        "{:?}",
        refresh.body
    );

    // The push production was waiting to make is failed, not made here.
    let copy = browser.get(&format!("/api/copies/{}", prod.copy)).await;
    assert_status(&copy, StatusCode::OK);
    let update = &copy.body["discogs_pushes"][0];
    assert_eq!(update["state"], "failed");
    assert_eq!(update["error"], adopt::PUSH_ERROR);

    // Work in flight ended.
    let [running, queued, planned] = prod.jobs;
    for (job, state) in [
        (running, "failed"),
        (queued, "cancelled"),
        (planned, "cancelled"),
    ] {
        let job = browser.get(&format!("/api/jobs/{job}")).await;
        assert_status(&job, StatusCode::OK);
        assert_eq!(job.body["state"], state, "{}", job.body);
        let by = if state == "cancelled" {
            json!("server")
        } else {
            Value::Null
        };
        assert_eq!(job.body["stopped_by"], by, "{}", job.body);
    }
    let session = sqlx::query!(
        r#"SELECT state::text AS "state!", removed_at IS NOT NULL AS "removed!", message
           FROM rip_sessions WHERE id = $1"#,
        prod.rip_session
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(session.state, "failed");
    assert!(session.removed);
    assert_eq!(session.message.as_deref(), Some(adopt::RIP_SESSION_MESSAGE));

    // Relinked here, with pushing off: the Collection uses Discogs again,
    // and a save's push waits instead of reaching Discogs.
    let relinked = browser
        .put(
            &format!("/api/collections/{}/discogs", prod.collection),
            json!({"token": TOKEN}),
        )
        .await;
    assert_status(&relinked, StatusCode::OK);
    fake.clear_requests();
    let now = browser
        .post(&format!("/api/copies/{}/discogs-push", prod.copy), None)
        .await;
    assert_status(&now, StatusCode::CONFLICT);
    assert!(fake.writes().is_empty());

    // Adopted, it is this instance's own: running it again refuses.
    let again = adopt::adopt(&pool, PRODUCTION, DEV).await.unwrap_err();
    assert!(
        matches!(
            again.downcast_ref(),
            Some(Refused::OwnDatabase { users: 1, .. })
        ),
        "{again:#}"
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_database_that_looks_like_this_instance_s_own_is_refused(pool: PgPool) {
    let fake = FakeDiscogs::start().await;
    let mut prod = production(&pool, &fake).await;
    let refused = |error: anyhow::Error| error.downcast::<Refused>().unwrap();

    // Run with production's own configuration, by mistake.
    assert_eq!(
        refused(
            adopt::adopt(&pool, PRODUCTION, PRODUCTION)
                .await
                .unwrap_err()
        ),
        Refused::SameIssuer(PRODUCTION.to_owned())
    );
    // The issuer mistyped: there's nobody to move.
    let typo = "https://auth.example.test/application/o/discurator";
    match refused(adopt::adopt(&pool, typo, DEV).await.unwrap_err()) {
        Refused::NothingToAdopt { from, issuers } => {
            assert_eq!(from, typo);
            assert_eq!(
                issuers.into_iter().collect::<Vec<_>>(),
                [(PRODUCTION.to_owned(), 1)]
            );
        }
        other => panic!("{other:?}"),
    }
    // Someone has signed in through this instance already.
    auth::sign_in(&pool, &identity(DEV, "Al")).await.unwrap();
    assert_eq!(
        refused(adopt::adopt(&pool, PRODUCTION, DEV).await.unwrap_err()),
        Refused::OwnDatabase {
            issuer: DEV.to_owned(),
            users: 1
        }
    );

    // Nothing changed: the session, the Agent and the jobs are as they were.
    assert_status(&prod.browser.get("/api/me").await, StatusCode::OK);
    let agent = prod
        .browser
        .get(&format!("/api/agents/{}", prod.agent))
        .await;
    assert_eq!(agent.body["enabled"], true);
    let job = prod
        .browser
        .get(&format!("/api/jobs/{}", prod.jobs[0]))
        .await;
    assert_eq!(job.body["state"], "running");
}
