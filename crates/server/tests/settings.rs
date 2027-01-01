//! The server's settings (`/api/settings`, #460), and the command line's
//! `discurator-server settings …`.

use crate::support;

use axum::http::StatusCode;
use discurator_server::{
    admin::{self, Command, McpSetting, SettingsCommand, Switch},
    auth::{self, Auth, Identity, session},
    router,
    settings::{self, ServerSettings},
    users,
};
use serde_json::json;
use sqlx::PgPool;
use support::Browser;

/// A browser signed in as `subject`, made an Administrator if `admin`, on
/// `state`'s app.
async fn signed_in(state: &discurator_server::AppState, subject: &str, admin: bool) -> Browser {
    let user = auth::sign_in(
        &state.db,
        &Identity {
            issuer: "https://idp.example.test".to_owned(),
            subject: subject.to_owned(),
            name: subject.to_owned(),
            email: None,
        },
    )
    .await
    .unwrap();
    if admin {
        users::set_admin(&state.db, user.id, true).await.unwrap();
    }
    let token = session::create(&state.db, user.id, support::SESSION_LIFETIME)
        .await
        .unwrap();
    let mut browser = Browser::new(router(state.clone()));
    browser.cookies.insert(session::COOKIE.to_owned(), token);
    browser
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn everyone_sees_the_settings_and_they_start_off(pool: PgPool) {
    let state = support::state(pool.clone());
    let mut kim = signed_in(&state, "kim", false).await;
    let settings = kim.get("/api/settings").await;
    assert_eq!(settings.status, StatusCode::OK, "{:?}", settings.body);
    assert_eq!(
        settings.body,
        json!({"mcp_enabled": false, "mcp_raw_api": false})
    );

    let mut nobody = Browser::new(support::app(pool, Auth::default()));
    assert_eq!(
        nobody.get("/api/settings").await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn only_an_admin_changes_them_and_a_change_is_published(pool: PgPool) {
    let state = support::state(pool.clone());
    let mut kim = signed_in(&state, "kim", false).await;
    let mut alex = signed_in(&state, "alex", true).await;
    let on = json!({"mcp_enabled": true, "mcp_raw_api": false});

    let refused = kim.put("/api/settings", on.clone()).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert_eq!(refused.body["message"], auth::ADMIN_ONLY);
    assert!(!settings::get(&pool).await.unwrap().mcp_enabled);

    let mut stream = state.events.subscribe(1, None);
    stream.next().await.unwrap(); // the stream's opening id
    let changed = alex.put("/api/settings", on.clone()).await;
    assert_eq!(changed.status, StatusCode::OK, "{:?}", changed.body);
    assert_eq!(changed.body, on);
    assert_eq!(kim.get("/api/settings").await.body, on);
    let event = stream.next().await.unwrap();
    let data: serde_json::Value = serde_json::from_str(&event.data.unwrap()).unwrap();
    assert_eq!(data, json!({"type": "settings_changed"}));

    // Saving them as they are changes nothing, and says nothing.
    let position = state.events.position();
    let same = alex.put("/api/settings", on.clone()).await;
    assert_eq!(same.status, StatusCode::OK);
    assert_eq!(state.events.position(), position);

    // The whole object, and nothing else.
    for bad in [
        json!({"mcp_enabled": true}),
        json!({"mcp_enabled": true, "mcp_raw_api": false, "colour": "red"}),
    ] {
        let response = alex.put("/api/settings", bad.clone()).await;
        assert_eq!(response.status, StatusCode::BAD_REQUEST, "{bad}");
    }
}

/// Run a settings command and return what it printed.
async fn run(pool: &PgPool, command: SettingsCommand) -> String {
    let mut out = Vec::new();
    admin::execute(pool, Command::Settings(command), &mut out)
        .await
        .unwrap();
    String::from_utf8(out).unwrap()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_command_line_shows_and_switches_them(pool: PgPool) {
    assert_eq!(
        run(&pool, SettingsCommand::Show).await,
        "MCP server:  off\nMCP raw API: off\n"
    );
    let mcp = |command| SettingsCommand::Mcp { command };
    assert_eq!(
        run(&pool, mcp(McpSetting::On)).await,
        "MCP server:  on\nMCP raw API: off\n"
    );
    assert_eq!(
        run(&pool, mcp(McpSetting::RawApi { state: Switch::On })).await,
        "MCP server:  on\nMCP raw API: on\n"
    );
    assert_eq!(
        settings::get(&pool).await.unwrap(),
        ServerSettings {
            mcp_enabled: true,
            mcp_raw_api: true
        }
    );
    assert_eq!(
        run(&pool, mcp(McpSetting::On)).await,
        "Nothing changed.\nMCP server:  on\nMCP raw API: on\n"
    );
    run(&pool, mcp(McpSetting::Off)).await;
    run(&pool, mcp(McpSetting::RawApi { state: Switch::Off })).await;
    assert_eq!(
        settings::get(&pool).await.unwrap(),
        ServerSettings {
            mcp_enabled: false,
            mcp_raw_api: false
        }
    );
}

/// A running server follows a change made elsewhere, such as on the command
/// line, at its next request: nothing is cached.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_change_on_the_command_line_shows_at_once(pool: PgPool) {
    let state = support::state(pool.clone());
    let mut kim = signed_in(&state, "kim", false).await;
    run(
        &pool,
        SettingsCommand::Mcp {
            command: McpSetting::On,
        },
    )
    .await;
    assert_eq!(kim.get("/api/settings").await.body["mcp_enabled"], true);
}
