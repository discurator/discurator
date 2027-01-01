//! Which form of each Text a response shows: the signed-in User's display
//! preferences, for the whole request.
//!
//! Every [`Text`] in a response carries `display`, the form its reader's
//! preference list picks, next to its Original and Variants; every Artist
//! credit carries `display`, its entries resolved one by one and joined.
//! Nothing in a route has to pass the preferences along for that:
//!
//! - [`scope`] wraps every request (a layer in `lib.rs`), with room for one
//!   preference list;
//! - the [`User`](crate::auth::User) extractor puts the User's
//!   `display_variants` there ([`set`]) when it finds them signed in;
//! - `Text`'s and `ArtistCredit`'s `Serialize` read them ([`resolve`]) while
//!   the handler's `Json` turns into the response body, which happens
//!   inside the request's future.
//!
//! Without a User (an Agent's request, or serialising outside a request),
//! the list is empty, so `display` is the Original. Only bodies serialised
//! before the response leaves the handler see the preferences: a streamed
//! body (the event stream) is serialised later, outside the scope, which
//! is fine while events carry ids and no names.

use std::{cell::RefCell, future::Future};

use axum::{extract::Request, middleware::Next, response::Response};

use super::Preferences;

tokio::task_local! {
    static DISPLAY: RefCell<Option<Preferences>>;
}

/// Run `future` (a request) with room for the reader's preferences.
pub async fn scope<F: Future>(future: F) -> F::Output {
    DISPLAY.scope(RefCell::new(None), future).await
}

/// The layer that gives every request its [`scope`].
pub async fn layer(request: Request, next: Next) -> Response {
    scope(next.run(request)).await
}

/// Show this request's Texts as `preferences` say. Does nothing outside a
/// [`scope`].
pub fn set(preferences: &Preferences) {
    let _ = DISPLAY.try_with(|display| *display.borrow_mut() = Some(preferences.clone()));
}

/// What `f` makes of the reader's preferences: this request's, or an empty
/// list (the Original) outside a request or without a User.
pub fn resolve<R>(f: impl FnOnce(&Preferences) -> R) -> R {
    let mut f = Some(f);
    let resolved = DISPLAY.try_with(|display| {
        let preferences = display.borrow();
        preferences
            .as_ref()
            .map(|preferences| (f.take().expect("called once"))(preferences))
    });
    match resolved {
        Ok(Some(resolved)) => resolved,
        _ => (f.take().expect("called once"))(&Preferences::default()),
    }
}

/// Run `f` as if a User with `preferences` were reading, as in a request:
/// for serialising a response outside one, as tests do.
pub fn with<R>(preferences: &Preferences, f: impl FnOnce() -> R) -> R {
    DISPLAY.sync_scope(RefCell::new(Some(preferences.clone())), f)
}
