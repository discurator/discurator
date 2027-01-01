//! Serving the built web app (`web/dist`) next to the API, so a deployment
//! is one server on one origin and the session cookie needs no CORS.
//!
//! Everything that isn't the API's is the web app's: a file from the web
//! root when there is one, otherwise `index.html`, so a client-side route
//! such as `/collections/1` loads the app, which then routes itself. Paths
//! under `/api` stay the API's and keep its JSON 404.
//!
//! A file with a `.br` or `.gz` beside it, as the image's build writes them
//! (`web/compress-dist.ts`), goes out as that one to a browser that accepts
//! it (#1324). A build without them is served as it is. The API's answers
//! are never compressed: they hold secrets next to text a caller chose, which
//! their compressed size could give away (BREACH).

use std::path::Path;

use axum::{
    Router,
    http::{
        HeaderMap, HeaderValue, Response, StatusCode,
        header::{CACHE_CONTROL, HOST, VARY},
    },
    routing::any,
};
use tower_http::{
    services::{ServeDir, ServeFile},
    set_header::SetResponseHeader,
};

use crate::{AppState, auth::cookies::forwarded_proto, error::ApiError};

/// Where browsers reach this server: the OIDC redirect URL's origin, or,
/// without a provider (the dev sign-in), the request's `Host`, with
/// `X-Forwarded-Proto` when a proxy sends it. For links to the web app
/// (`https://cd.example`), and for telling a page of the server's own from
/// another's. `None` without a usable `Host`.
pub fn origin(state: &AppState, headers: &HeaderMap) -> Option<String> {
    if let Some(provider) = &state.auth.oidc {
        return Some(provider.origin());
    }
    let host = headers
        .get(HOST)
        .and_then(|value| value.to_str().ok())
        .filter(|host| !host.is_empty() && host.chars().all(|c| c.is_ascii_graphic()))?;
    let proto = forwarded_proto(headers)
        .filter(|proto| *proto == "https" || *proto == "http")
        .unwrap_or("http");
    Some(format!("{proto}://{host}"))
}

/// The file every path the web app routes itself gets.
pub const INDEX: &str = "index.html";

/// `api`, with the web app in `root` answering every path the API doesn't.
pub fn serve(api: Router<AppState>, root: &Path) -> Router<AppState> {
    // Vite puts the bundles under assets/, named by a hash of their contents:
    // a name never changes meaning, so browsers may keep them for good. A
    // missing one is a 404, not index.html, or a stale page would get HTML
    // for its script.
    let assets = ServeDir::new(root.join("assets"))
        .precompressed_br()
        .precompressed_gzip()
        .fallback(not_found());
    let assets = SetResponseHeader::if_not_present(assets, VARY, vary_when_not_modified);
    let assets = SetResponseHeader::overriding(assets, CACHE_CONTROL, |response: &Response<_>| {
        response
            .status()
            .is_success()
            .then_some(HeaderValue::from_static(
                "public, max-age=31536000, immutable",
            ))
    });

    // index.html (and anything else at the top) has a fixed name, so the
    // browser has to ask again each time, or it keeps an old build's page.
    let index = ServeFile::new(root.join(INDEX))
        .precompressed_br()
        .precompressed_gzip();
    let app = ServeDir::new(root)
        .precompressed_br()
        .precompressed_gzip()
        .fallback(index);
    let app = SetResponseHeader::if_not_present(app, VARY, vary_when_not_modified);
    let app =
        SetResponseHeader::overriding(app, CACHE_CONTROL, HeaderValue::from_static("no-cache"));

    api.route("/api", any(|| async { ApiError::NotFound }))
        .route("/api/{*rest}", any(|| async { ApiError::NotFound }))
        .nest_service("/assets", assets)
        .fallback_service(app)
}

/// `ServeDir` sends `Vary` with a file, but not with a 304, which has to have
/// the file's (RFC 9110, 15.4.5).
fn vary_when_not_modified<B>(response: &Response<B>) -> Option<HeaderValue> {
    (response.status() == StatusCode::NOT_MODIFIED)
        .then_some(HeaderValue::from_static("accept-encoding"))
}

fn not_found() -> axum::routing::MethodRouter {
    any(|| async { ApiError::NotFound })
}
