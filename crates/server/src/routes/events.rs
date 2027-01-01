//! `GET /api/events`: live updates for browsers, as server-sent events.
//!
//! The stream and its reconnect rules are described in [`crate::events`].
//!
//! Debug builds also have `POST /api/events/dev-ping`, which publishes a
//! [`LiveEvent::Ping`] for trying the stream out by hand, to the sender's own
//! streams only: smoke tests running side by side, each signed in as its
//! own User, don't get each other's pings. Like the dev
//! sign-in, it answers only with `DISCURATOR_DEV_SIGN_IN` set and isn't in
//! the OpenAPI document.

use std::{convert::Infallible, time::Duration};

use crate::openapi::routes;
use axum::{
    extract::State,
    http::{HeaderMap, HeaderName, HeaderValue},
    response::{
        IntoResponse,
        sse::{Event, KeepAlive, Sse},
    },
};
use futures_util::stream;
use sqlx::PgPool;
use tokio::time::{Instant, Interval, MissedTickBehavior};
use utoipa_axum::router::OpenApiRouter;

use crate::{
    AppState,
    auth::Caller,
    error::{ApiError, ErrorBody},
    event_streams::{self, Key},
    events::{Delivery, LiveEvent, Subscription, Viewer},
};

pub fn router() -> OpenApiRouter<AppState> {
    let router = OpenApiRouter::new().routes(routes!(events));
    // Not compiled into release builds at all, whatever the configuration.
    #[cfg(debug_assertions)]
    let router = router.route("/api/events/dev-ping", axum::routing::post(dev::ping));
    router
}

/// How often an idle stream sends a comment, so proxies and browsers don't
/// time it out.
const KEEP_ALIVE: Duration = Duration::from_secs(15);

/// Live updates
///
/// A stream of server-sent events (`text/event-stream`) for as long as the
/// connection stays open. Each event's `data` is a `LiveEvent` as JSON, and
/// each has an `id`, which is opaque.
///
/// When reconnecting, send the last id received as `Last-Event-ID`
/// (`EventSource` does this by itself). The events missed since then are
/// replayed if the server still has them, after an event with that id and
/// no data; otherwise the first event is a `resync`: refetch whatever is
/// shown. A connection without `Last-Event-ID` starts with an event that
/// has an id and no data, so even a client that hasn't received anything
/// yet can resume. Connect before fetching what to show, or resume from
/// `GET /api/me`'s `event_id` fetched before it, so nothing published in
/// between is missed.
///
/// The stream ends when what it was opened with stops working: the session
/// ends, the token is revoked, or the User is disabled. Also when they become
/// an Administrator or stop being one: connect again.
#[utoipa::path(
    get,
    path = "/api/events",
    tag = "events",
    security(("session" = []), ("personal_token" = [])),
    params(
        ("Last-Event-ID" = Option<String>, Header,
            description = "The id of the last event received, when reconnecting."),
    ),
    responses(
        (status = OK, description = "The stream of events.", content_type = "text/event-stream",
            body = LiveEvent),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn events(
    Caller { user, key }: Caller,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    let last_event_id = headers
        .get("last-event-id")
        .map(|value| value.to_str().unwrap_or_default());
    let viewer = Viewer {
        user_id: user.id,
        is_admin: user.is_admin,
    };
    // Kept before it is checked again: what takes the right to it away in
    // between either finds it there or shows here.
    let kept = state.events.streams().open(user.id, key.clone());
    if !event_streams::key_works(&state.db, user.id, user.is_admin, &key).await? {
        return Err(ApiError::Unauthenticated);
    }
    let every = state.events.streams().recheck();
    let mut recheck = tokio::time::interval_at(Instant::now() + every, every);
    // A client that stopped reading for an hour needs one check, not sixty.
    recheck.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let open = Open {
        subscription: state.events.subscribe_as(viewer, last_event_id),
        kept,
        recheck,
        db: state.db,
        viewer,
        key,
    };
    let stream = stream::unfold(open, |mut open| async move {
        let delivery = open.next().await?;
        Some((Ok::<_, Infallible>(event(delivery)), open))
    });
    Ok((
        // Tell nginx and the like not to buffer the stream.
        [(
            HeaderName::from_static("x-accel-buffering"),
            HeaderValue::from_static("no"),
        )],
        Sse::new(stream).keep_alive(KeepAlive::new().interval(KEEP_ALIVE)),
    ))
}

/// A stream that is being sent.
struct Open {
    subscription: Subscription,
    kept: event_streams::Stream,
    recheck: Interval,
    db: PgPool,
    viewer: Viewer,
    key: Key,
}

impl Open {
    /// The next thing to send, or `None` once the stream is to end.
    async fn next(&mut self) -> Option<Delivery> {
        loop {
            tokio::select! {
                biased;
                () = self.kept.ended() => return None,
                _ = self.recheck.tick() => {
                    let Viewer { user_id, is_admin } = self.viewer;
                    match event_streams::key_works(&self.db, user_id, is_admin, &self.key).await {
                        Ok(true) => {}
                        Ok(false) => return None,
                        // Without the database nobody's rights can have
                        // changed: ask again next time.
                        Err(error) => tracing::warn!(%error, "couldn't check an event stream"),
                    }
                }
                delivery = self.subscription.next() => return delivery,
            }
        }
    }
}

fn event(delivery: Delivery) -> Event {
    let event = Event::default().id(delivery.id);
    match delivery.data {
        Some(data) => event.data(&*data),
        None => event,
    }
}

/// The test-event trigger for local development. It exists only in debug
/// builds, and even there only answers with `DISCURATOR_DEV_SIGN_IN` set.
#[cfg(debug_assertions)]
mod dev {
    use axum::{Json, extract::State};
    use serde::{Deserialize, Serialize};

    use crate::{AppState, auth::User, error::ApiError, events::LiveEvent, extract};

    #[derive(Default, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct DevPing {
        message: Option<String>,
    }

    #[derive(Serialize)]
    pub(super) struct Published {
        id: String,
    }

    pub(super) async fn ping(
        user: User,
        State(state): State<AppState>,
        body: Option<extract::Json<DevPing>>,
    ) -> Result<Json<Published>, ApiError> {
        if !state.auth.dev_sign_in {
            return Err(ApiError::NotFound);
        }
        let request = body.map(|extract::Json(body)| body).unwrap_or_default();
        let message = request
            .message
            .unwrap_or_else(|| format!("ping from {}", user.name));
        let id = state
            .events
            .publish_to(user.id, LiveEvent::Ping { message });
        Ok(Json(Published { id }))
    }
}
