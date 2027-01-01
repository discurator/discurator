//! The Discurator server: REST API, web app and the Agents' WebSocket.
//!
//! `main.rs` only parses the command line; everything else lives here so the
//! integration tests in `tests/` can build the same router.

pub mod access;
pub mod adding;
pub mod admin;
pub mod adopt;
pub mod agents;
pub mod artist_credits;
pub mod artist_list;
pub mod artist_merge;
pub mod artist_pull;
pub mod artist_snapshots;
pub mod artists;
pub mod auth;
pub mod barcodes;
pub mod bulk;
pub mod capabilities;
mod capped;
pub mod collections;
pub mod condition;
pub mod config;
pub mod connections;
pub mod copies;
pub mod copy_photos;
pub mod db;
pub mod disc_suggestions;
pub mod discogs;
pub mod drive_offsets;
pub mod drives;
pub mod error;
pub mod event_streams;
pub mod events;
pub mod export;
mod extract;
#[cfg(feature = "faults")]
pub mod faults;
pub mod fill_in;
pub mod following;
pub mod formats;
pub mod healthcheck;
pub mod history;
pub mod holdings;
pub mod images;
pub mod jobs;
pub mod limiter;
pub mod listing;
pub mod locations;
pub mod managed_users;
pub mod mcp;
pub mod media_libraries;
pub mod musicbrainz;
mod openapi;
pub mod packaging;
pub mod personal_tokens;
pub mod pressings;
pub mod pull;
pub mod release_types;
pub mod releases;
pub mod revision;
pub mod rip_sessions;
pub mod rips;
mod routes;
pub mod scans;
pub mod secret_key;
pub mod settings;
pub mod snapshots;
pub mod stopped;
pub mod suggested_copies;
pub mod suggested_links;
pub mod suggested_merges;
pub mod text;
pub mod token;
pub mod transfers;
pub mod user_groups;
pub mod users;
mod web;
pub mod work_filters;

use std::{net::SocketAddr, path::Path, sync::Arc, time::Duration};

use anyhow::Context;
use axum::{
    Router,
    body::Bytes,
    http::{
        Request,
        header::{CONTENT_TYPE, HeaderValue},
    },
    routing::get,
};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tower_http::trace::TraceLayer;
use utoipa_axum::router::OpenApiRouter;

use crate::{
    auth::Auth,
    config::Config,
    connections::Connections,
    discogs::Discogs,
    drive_offsets::DriveOffsets,
    error::ApiError,
    events::Bus,
    images::apple_music::{self, AppleMusic},
    images::cover_art_archive,
    images::cover_art_archive::CoverArtArchive,
    images::store::Store as ImageStore,
    musicbrainz::MusicBrainz,
    secret_key::SecretKey,
};

/// The server's version: `DISCURATOR_VERSION` when it was built, as CI and
/// the container image build set it (from `packaging/version.sh`), otherwise
/// the crate's.
pub const VERSION: &str = match option_env!("DISCURATOR_VERSION") {
    // An image built without the build argument still sets it, empty.
    Some(version) if !version.is_empty() => version,
    _ => env!("CARGO_PKG_VERSION"),
};

/// What every handler can reach.
#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
    pub auth: Arc<Auth>,
    /// Live updates for browsers (`GET /api/events`).
    pub events: Bus,
    /// The Agents connected over the Agent WebSocket (`GET /api/agent/ws`),
    /// for sending them commands.
    pub connections: Connections,
    /// The AccurateRip drive offset list, which Drives' read offsets are
    /// looked up in, and fetching it anew. The default is empty, and can't
    /// be fetched.
    pub drive_offsets: DriveOffsets,
    /// The MusicBrainz client. Its rate limit is the whole process's, so
    /// everything that asks MusicBrainz goes through this one.
    pub musicbrainz: MusicBrainz,
    /// The Discogs client. It spaces out each token's requests, so
    /// everything that asks Discogs goes through this one.
    pub discogs: Discogs,
    /// The key Collections' Discogs tokens are sealed with, from the
    /// `secret_key` setting or the data directory's `secret.key`. Without
    /// it, Collections can't be linked to Discogs.
    pub secret_key: Option<SecretKey>,
    /// Where files relayed between Agents wait: `transfers/` in the data
    /// directory. Without one, no Transfer between Agents can start.
    pub transfer_spool: transfers::Spool,
    /// Where Release images are kept: `images/` in the data directory.
    /// Without a data directory, none can be added.
    pub images: ImageStore,
    /// The Cover Art Archive client, which spaces out its requests for the
    /// whole process, so everything that asks it goes through this one.
    pub cover_art_archive: CoverArtArchive,
    /// The Apple Music client (iTunes Search API), likewise.
    pub apple_music: AppleMusic,
    /// The following libraries being compared with their sources, so that
    /// many changes at once make few comparisons.
    pub following: following::Checks,
}

/// Every documented route, and the OpenAPI document describing them.
fn api() -> (Router<AppState>, utoipa::openapi::OpenApi) {
    OpenApiRouter::with_openapi(openapi::base())
        .merge(routes::health::router())
        .merge(routes::version::router())
        .merge(routes::auth::router())
        .merge(routes::users::router())
        .merge(routes::identity_provider::router())
        .merge(routes::two_factor::router())
        .merge(routes::managed_users::router())
        .merge(routes::user_groups::router())
        .merge(routes::personal_tokens::router())
        .merge(routes::device_sign_in::router())
        .merge(routes::events::router())
        .merge(routes::agents::router())
        .merge(routes::agent_socket::router())
        .merge(routes::drives::router())
        .merge(routes::drive_offsets::router())
        .merge(routes::media_libraries::router())
        .merge(routes::follow_dry_runs::router())
        .merge(routes::taking_over::router())
        .merge(routes::scans::router())
        .merge(routes::bulk_jobs::router())
        .merge(routes::transfers::router())
        .merge(routes::jobs::router())
        .merge(routes::artists::router())
        .merge(routes::texts::router())
        .merge(routes::releases::router())
        .merge(routes::collections::router())
        .merge(routes::copies::router())
        .merge(routes::copy_photos::router())
        .merge(routes::export::router())
        .merge(routes::adding::router())
        .merge(routes::rips::router())
        .merge(routes::rip_sessions::router())
        .merge(routes::holdings::router())
        .merge(routes::locations::router())
        .merge(routes::snapshots::router())
        .merge(routes::artist_snapshots::router())
        .merge(routes::musicbrainz::router())
        .merge(routes::discogs::router())
        .merge(routes::discogs_accounts::router())
        .merge(routes::discogs_connection::router())
        .merge(routes::suggested_copies::router())
        .merge(routes::suggested_merges::router())
        .merge(routes::suggested_links::router())
        .merge(routes::fill_in::router())
        .merge(routes::discogs_sync::router())
        .merge(routes::pull::router())
        .merge(routes::images::router())
        .merge(routes::settings::router())
        .merge(routes::history::router())
        .split_for_parts()
}

/// The OpenAPI document for the whole API, as JSON: what `/openapi.json`
/// serves and `crates/server/openapi.json` holds.
pub fn openapi_json() -> String {
    openapi::to_json(&api().1)
}

/// The schema names two different types publish, one line each naming who
/// publishes each, and any schema in the document that no route registered
/// with `openapi::routes!` publishes. The document keeps only one schema of
/// a name, so this must be empty (`tests/openapi.rs`).
pub fn openapi_schema_clashes() -> Vec<String> {
    let (_, spec) = api();
    openapi::SCHEMAS.problems(&spec)
}

/// The whole HTTP API.
pub fn router(state: AppState) -> Router {
    build(state, None)
}

/// The API, with the built web app in `web_root` (holding `index.html`)
/// answering every other path.
pub fn router_with_web_app(state: AppState, web_root: &Path) -> Router {
    build(state, Some(web_root))
}

fn build(state: AppState, web_root: Option<&Path>) -> Router {
    let (api, spec) = api();
    let spec = Bytes::from(openapi::to_json(&spec));
    // The REST API as the MCP server's tools call it, in-process: the same
    // routes, with the same JSON for a 404 or 405, and room for the User's
    // display preferences, but without the MCP server itself.
    let rest = api
        .clone()
        .method_not_allowed_fallback(|| async { ApiError::MethodNotAllowed })
        .fallback(|| async { ApiError::NotFound });
    // In the tests, the tools' requests are each held to the history here,
    // where their changes are made, rather than around the MCP request
    // that makes them (`history::check`).
    #[cfg(debug_assertions)]
    let rest = rest.layer(axum::middleware::from_fn_with_state(
        state.clone(),
        history::check::layer,
    ));
    let rest = rest
        .layer(axum::middleware::from_fn(text::display::layer))
        .layer(axum::middleware::from_fn(history::layer))
        .with_state(state.clone());
    let api = api
        .merge(mcp::router(state.clone(), rest))
        .route(
            "/openapi.json",
            get(move || async move {
                (
                    [(CONTENT_TYPE, HeaderValue::from_static("application/json"))],
                    spec,
                )
            }),
        )
        // A JSON body for a 405 too, like every other error. It applies to
        // the routes added so far, so it comes after the last one.
        .method_not_allowed_fallback(|| async { ApiError::MethodNotAllowed });
    let app = match web_root {
        Some(root) => web::serve(api, root),
        None => api.fallback(|| async { ApiError::NotFound }),
    };
    // In the tests, every change is held to the history (`history::check`).
    #[cfg(debug_assertions)]
    let app = app.layer(axum::middleware::from_fn_with_state(
        state.clone(),
        history::check::layer,
    ));
    // Room for the signed-in User's display preferences, which their
    // responses' Texts are shown in (`text::display`).
    app.layer(axum::middleware::from_fn(text::display::layer))
        // Who each request's changes are by (`history`).
        .layer(axum::middleware::from_fn(history::layer))
        .layer(
            // The path only, not the query: the OIDC callback's carries the
            // authorization code.
            TraceLayer::new_for_http().make_span_with(|request: &Request<_>| {
                tracing::debug_span!(
                    "request",
                    method = %request.method(),
                    path = request.uri().path(),
                )
            }),
        )
        .with_state(state)
}

/// Connect to the database, apply pending migrations, and serve until
/// SIGTERM or Ctrl-C.
/// Say what the startup image sweep did.
fn log_sweep(swept: &crate::images::Swept) {
    use crate::images::{QUARANTINE_DAYS, SWEEP_MAX};
    if swept.restored > 0 {
        tracing::info!(
            images = swept.restored,
            "put image files back from images/quarantine/, since the database names them again"
        );
    }
    if swept.expired > 0 {
        tracing::info!(
            images = swept.expired,
            "deleted image files kept in images/quarantine/ for {QUARANTINE_DAYS} days"
        );
    }
    if swept.quarantined > 0 {
        tracing::info!(
            images = swept.quarantined,
            "moved image files no row names to images/quarantine/, most likely left by adds \
             interrupted when the server last stopped. They are deleted after \
             {QUARANTINE_DAYS} days, or put back at a start by then if the database names them \
             again"
        );
    }
    if let Some(unnamed) = swept.refused {
        tracing::warn!(
            images = unnamed,
            named = swept.kept - unnamed,
            "left alone the image files no database row names: there are more than the \
             {SWEEP_MAX} that interrupted adds leave, so this is probably not the database they \
             belong to (an empty or wrong DISCURATOR_DATABASE_URL, or a restore not finished). If \
             it is the right one, the images whose rows it lacks stay on disk unused"
        );
    }
}

pub async fn serve(config: Config) -> anyhow::Result<()> {
    let auth = Auth::from_config(&config).context("checking the sign-in settings")?;
    if auth.dev_sign_in {
        tracing::warn!("the dev sign-in is on: anyone who can reach the server can sign in");
    }
    if auth.allow_plain_http {
        tracing::warn!(
            "DISCURATOR_ALLOW_PLAIN_HTTP is on: Users can sign in over plain HTTP, where anyone \
             on the network can read their password and their session. Use it only on a trusted \
             home network, and never on a server the internet can reach"
        );
    }
    if auth.passwords.is_some() && auth.trusted_proxies.is_none() {
        tracing::info!(
            "DISCURATOR_TRUSTED_PROXIES isn't set, so wrong passwords are slowed down for each \
             username, but not for each address they come from. Set it to your reverse proxy's \
             address to have both"
        );
    }
    let db = db::connect(&config.database_url)
        .await
        .context("connecting to the database")?;
    db::MIGRATOR
        .run(&db)
        .await
        .context("applying database migrations")?;
    match auth.admin_group() {
        Some(group) => tracing::info!(
            group,
            "signing in makes the members of the provider's admin group Administrators"
        ),
        None => {
            let forgotten = users::forget_admins_from_group(&db)
                .await
                .context("forgetting the Administrators the provider's admin group made")?;
            if forgotten > 0 {
                tracing::warn!(
                    users = forgotten,
                    "DISCURATOR_OIDC_ADMIN_GROUP isn't set: the Users the provider's admin group \
                     made Administrators no longer are, unless the command line made them one too"
                );
            }
        }
    }
    user_groups::set_provider(&db, auth.oidc.as_ref().map(auth::oidc::Provider::issuer))
        .await
        .context("recording the identity provider, whose groups can give User groups members")?;
    let setup_code = match &auth.passwords {
        Some(passwords) => passwords
            .setup
            .open(&db)
            .await
            .context("looking for Users")?,
        None => None,
    };
    if setup_code.is_none() {
        warn_without_admins(&db, &auth).await?;
    }
    let interrupted = jobs::fail_interrupted(&db)
        .await
        .context("ending the jobs the last run left running")?;
    if interrupted > 0 {
        tracing::warn!(
            jobs = interrupted,
            "ended the jobs that were running when the server last stopped"
        );
    }
    let imports = discogs::import::interrupt_running(&db)
        .await
        .context("marking the Discogs imports the last run left running")?;
    if imports > 0 {
        tracing::warn!(
            imports,
            "the server stopped during Discogs imports: running them again carries on"
        );
    }
    let accepts = suggested_copies::interrupt_running(&db)
        .await
        .context("marking the accepting of suggested Copies the last run left running")?;
    if accepts > 0 {
        tracing::warn!(
            collections = accepts,
            "the server stopped while accepting suggested Copies: starting it again carries on"
        );
    }
    if suggested_links::search::interrupt_running(&db)
        .await
        .context("marking the Link search the last run left running")?
        > 0
    {
        tracing::warn!("the server stopped during a Link search: resume it");
    }
    if fill_in::interrupt_running(&db)
        .await
        .context("marking the Fill-in pull the last run left running")?
        > 0
    {
        tracing::warn!("the server stopped during a Fill-in pull: carry it on");
    }
    if suggested_merges::interrupt_running(&db)
        .await
        .context("marking the search for suggested merges the last run left running")?
        > 0
    {
        tracing::warn!("the server stopped while searching for suggested merges: run it again");
    }
    let pushes = discogs::push::interrupt_running(&db)
        .await
        .context("taking up the Discogs pushes the last run left running")?;
    if pushes > 0 {
        tracing::info!(
            pushes,
            "the server stopped during Discogs pushes: they are tried again"
        );
    }

    if let Some(data_dir) = &config.data_dir {
        std::fs::create_dir_all(data_dir)
            .with_context(|| format!("creating the data directory {}", data_dir.display()))?;
        tracing::info!(path = %data_dir.display(), "data directory");
    }
    if let Some(web_root) = &config.web_root {
        let index = web_root.join(web::INDEX);
        if !index.is_file() {
            anyhow::bail!(
                "DISCURATOR_WEB_ROOT is {}, which has no {}: point it at the built web app \
                 (web/dist)",
                web_root.display(),
                web::INDEX,
            );
        }
        tracing::info!(path = %web_root.display(), "serving the web app");
    }

    // Fetched only when an Administrator asks (#431); loaded from its file now.
    let drive_offsets = DriveOffsets::open(
        config.drive_offsets.as_deref(),
        config.data_dir.as_deref(),
        drive_offsets::page::AccurateRip::new(
            &config.accuraterip_url,
            &format!("Discurator/{VERSION} (drive offsets)"),
        ),
    )?;
    let images = ImageStore::open(config.data_dir.as_deref(), config.image_max_bytes)
        .context("clearing the interrupted image writes in the data directory")?;
    if !images.is_available() {
        tracing::warn!(
            "DISCURATOR_DATA_DIR is unset: Release images can't be kept, so none can be added"
        );
    }
    match crate::images::sweep(&db, &images).await {
        Ok(swept) => log_sweep(&swept),
        Err(error) => tracing::warn!(
            error = format!("{error:#}"),
            "couldn't look for image files no row names"
        ),
    }

    let listener = TcpListener::bind(config.listen)
        .await
        .with_context(|| format!("listening on {}", config.listen))?;
    tracing::info!(address = %listener.local_addr()?, "listening");

    if config.musicbrainz_contact.is_none() {
        tracing::warn!(
            "DISCURATOR_MUSICBRAINZ_CONTACT is unset: MusicBrainz asks for a contact (a URL or an \
             email address) in the User-Agent, and may block clients without one"
        );
    }
    let musicbrainz = MusicBrainz::new(musicbrainz::Settings::new(
        &config.musicbrainz_url,
        config.musicbrainz_contact.as_deref(),
    ));
    tracing::info!(
        url = %config.musicbrainz_url,
        user_agent = %musicbrainz.settings().user_agent,
        "MusicBrainz"
    );

    let cover_art_archive = CoverArtArchive::new(cover_art_archive::Settings::new(
        &config.cover_art_archive_url,
        &musicbrainz.settings().user_agent,
    ));
    tracing::info!(url = %config.cover_art_archive_url, "the Cover Art Archive");

    let apple_music = AppleMusic::new(apple_music::Settings::new(
        &config.apple_music_url,
        format!("Discurator/{VERSION}"),
        &config.apple_music_country,
    ));
    tracing::info!(url = %config.apple_music_url, storefront = %config.apple_music_country, "Apple Music");

    // An empty value is as good as none: compose passes unset ones so.
    let key = config
        .discogs_consumer_key
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty());
    let secret = config
        .discogs_consumer_secret
        .as_ref()
        .filter(|secret| !secret.expose().trim().is_empty());
    let consumer = match (key, secret) {
        (Some(key), Some(secret)) => Some(discogs::Consumer {
            key: key.to_owned(),
            secret: config::Secret::new(secret.expose().trim()),
        }),
        (None, None) => None,
        _ => anyhow::bail!(
            "set both DISCURATOR_DISCOGS_CONSUMER_KEY and DISCURATOR_DISCOGS_CONSUMER_SECRET \
             (or _FILE) for Users to connect their Discogs accounts, or neither"
        ),
    };
    if consumer.is_some() {
        tracing::info!(
            "Users can connect their Discogs accounts through this server's Discogs app"
        );
    }
    let discogs = Discogs::new(discogs::Settings {
        push: config.discogs_push,
        consumer,
        authorize_url: config.discogs_authorize_url.clone(),
        ..discogs::Settings::new(&config.discogs_url, config.discogs_contact.as_deref())
    });
    if !config.discogs_push {
        tracing::warn!(
            "DISCURATOR_DISCOGS_PUSH is off: nothing is written to Discogs, and pushes wait \
             until it is on"
        );
    }
    let secret_key = SecretKey::load(config.secret_key.as_ref(), config.data_dir.as_deref())
        .context(
            "reading the secret key (DISCURATOR_SECRET_KEY or DISCURATOR_SECRET_KEY_FILE, or \
             secret.key in the data directory)",
        )?;
    match &secret_key {
        Some(key) => check_secret_key(&db, key).await?,
        None => tracing::warn!(
            "there is no secret key (DISCURATOR_SECRET_KEY or DISCURATOR_SECRET_KEY_FILE, or \
             secret.key in the data directory): \
             Collections can't be linked to Discogs, those linked can't use their tokens, and \
             two-factor can't be set up"
        ),
    }
    let unreadable = auth::two_factor::unreadable(&db, secret_key.as_ref())
        .await
        .context("reading the two-factor secrets")?;
    if unreadable > 0 {
        tracing::warn!(
            users = unreadable,
            "the secret key is missing or doesn't open these Users' two-factor secrets: was it \
             changed? They can't sign in with their password until it is back, or their \
             two-factor is reset with `discurator-server users reset-two-factor`"
        );
    }
    if config.discogs_contact.is_none() {
        tracing::warn!(
            "DISCURATOR_DISCOGS_CONTACT is unset: Discogs asks for a User-Agent that says how to \
             reach whoever runs the client (a URL or an email address)"
        );
    }
    tracing::info!(
        url = %config.discogs_url,
        user_agent = %discogs.settings().user_agent,
        "Discogs"
    );

    let origin = auth.oidc.as_ref().map(auth::oidc::Provider::origin);
    let events = Bus::default();
    // Who may see each Collection, for the events about them (#83).
    events.sharing().reload(&db).await?;
    let connections = Connections::default();
    let state = AppState {
        db,
        auth: Arc::new(auth),
        events: events.clone(),
        connections: connections.clone(),
        drive_offsets,
        musicbrainz,
        discogs,
        secret_key,
        transfer_spool: transfers::Spool::open(
            config.data_dir.as_deref(),
            config.transfer_spool_mib << 20,
        )
        .context("opening the Transfer spool")?,
        images,
        cover_art_archive,
        apple_music,
        following: following::Checks::default(),
    };
    media_libraries::trash::start_sweeping(state.clone());
    media_libraries::schedule::start(state.clone());
    following::start_checking(state.clone(), following::Pace::default());
    // Found albums a restart left waiting to be matched.
    if let Err(error) = scans::matching::resume(&state).await {
        tracing::warn!(%error, "couldn't resume matching Found albums");
    }
    // Bulk jobs a restart stopped while their jobs were being made.
    if let Err(error) = bulk::resume(&state).await {
        tracing::warn!(%error, "couldn't carry on executing bulk jobs");
    }
    // Transfers whose jobs ended while the server was down.
    if let Err(error) = transfers::resume(&state).await {
        tracing::warn!(%error, "couldn't carry Transfers on");
    }
    // Pushes to Discogs that come due later, such as retries; a write that
    // asks for one starts it at once.
    let pusher = tokio::spawn(discogs::push::run(state.clone()));
    // Pulling each imported Collection from Discogs again.
    let puller = (config.discogs_pull_minutes > 0).then(|| {
        let every = Duration::from_secs(u64::from(config.discogs_pull_minutes) * 60);
        tokio::spawn(discogs::sync::schedule(state.clone(), every))
    });
    let app = match &config.web_root {
        Some(web_root) => router_with_web_app(state, web_root),
        None => router(state),
    };
    // Last, so that it's the end of the log someone looks for it in.
    if let Some(code) = setup_code {
        announce_setup(&code, origin.as_deref());
    }
    // With the address of each connection, for the log of wrong passwords.
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        shutdown_signal().await;
        // Agent sockets and event streams never end by themselves, and
        // graceful shutdown waits for every connection. The sockets go
        // first, and get a moment to send their close frames, so the
        // streams still carry the Agents going offline.
        connections.close();
        connections.wait_closed(Duration::from_secs(2)).await;
        events.close();
    })
    .await
    .context("serving HTTP")?;
    // A push stopped part way is taken up again at the next start.
    pusher.abort();
    if let Some(puller) = puller {
        puller.abort();
    }
    tracing::info!("stopped");
    Ok(())
}

/// Write the Setup code to the log, for whoever runs the server, with where
/// to use it. Only a server with an identity provider knows its own address,
/// `origin`, from the redirect URL.
fn announce_setup(code: &token::Plaintext, origin: Option<&str>) {
    let page = match origin {
        Some(origin) => format!("{origin}/setup"),
        None => "/setup at this server's address".to_owned(),
    };
    tracing::warn!(
        "this server has no Users yet: open {page} in a browser, and make the first one, an \
         Administrator, with this Setup code: {}",
        code.expose()
    );
}

/// Warn when no Administrator could sign in with what is turned on, as when the
/// identity provider was turned off before any Administrator had a password.
/// Not when the next sign-in can make one: the dev sign-in, or the provider's
/// admin group.
async fn warn_without_admins(db: &sqlx::PgPool, auth: &Auth) -> anyhow::Result<()> {
    if auth.dev_sign_in || auth.admin_group().is_some() {
        return Ok(());
    }
    let issuer = auth.oidc.as_ref().map(auth::oidc::Provider::issuer);
    let admins =
        users::admins_who_can_sign_in(&mut *db.acquire().await?, auth.passwords.is_some(), issuer)
            .await
            .context("counting the Administrators who can sign in")?;
    if !admins.is_empty() {
        return Ok(());
    }
    if auth.passwords.is_some() {
        tracing::warn!(
            "no Administrator can sign in: add one with `discurator-server users add <username> --admin`, \
             or give a User who is one a password with `discurator-server users reset-password`"
        );
    } else {
        tracing::warn!(
            "no Administrator can sign in: once someone has signed in, make them one with \
             `discurator-server users promote`"
        );
    }
    Ok(())
}

/// Warn when the secret key doesn't open the Discogs tokens already kept,
/// as when it was changed: those Collections must be linked again.
async fn check_secret_key(db: &sqlx::PgPool, key: &SecretKey) -> anyhow::Result<()> {
    let linked = sqlx::query!("SELECT collection_id, token FROM discogs_accounts")
        .fetch_all(db)
        .await
        .context("reading the Discogs links")?;
    // `adopt-copy` leaves an empty token: there is nothing to open.
    let (dropped, sealed): (Vec<_>, Vec<_>) = linked.iter().partition(|row| row.token.is_empty());
    if !dropped.is_empty() {
        tracing::warn!(
            collections = ?dropped.iter().map(|row| row.collection_id).collect::<Vec<_>>(),
            "these Collections' Discogs links have no token (adopt-copy dropped them): link them \
             again to use Discogs"
        );
    }
    let unopened: Vec<i64> = sealed
        .iter()
        .filter(|row| discogs::accounts::opens(key, row.collection_id, &row.token).is_err())
        .map(|row| row.collection_id)
        .collect();
    // Users' Discogs connections (#86) are sealed with it too.
    let connections = sqlx::query!("SELECT user_id, token, token_secret FROM discogs_connections")
        .fetch_all(db)
        .await
        .context("reading the Discogs connections")?;
    let unopened_connections: Vec<i64> = connections
        .iter()
        .filter(|row| !discogs::connections::opens(key, row.user_id, &row.token, &row.token_secret))
        .map(|row| row.user_id)
        .collect();
    if !unopened_connections.is_empty() {
        tracing::warn!(
            users = ?unopened_connections,
            "the secret key doesn't open these Users' Discogs connections: was it changed? \
             They connect again"
        );
    }
    if unopened.is_empty() {
        tracing::info!(
            linked = sealed.len(),
            "the secret key opens every Discogs token"
        );
    } else {
        tracing::warn!(
            collections = ?unopened,
            "the secret key doesn't open these Collections' Discogs tokens: was it changed? \
             Link them again"
        );
    }
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut sigterm) => {
                sigterm.recv().await;
            }
            Err(_) => std::future::pending().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
    tracing::info!("shutting down");
}
