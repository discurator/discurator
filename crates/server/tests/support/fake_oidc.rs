//! A small OIDC provider for the sign-in tests: discovery, a JWKS, a token
//! endpoint that checks the client secret and PKCE and issues RS256-signed ID
//! tokens, and a userinfo endpoint. It listens on a random local port and
//! uses an Authentik-style issuer path.
//!
//! In the tests, the browser's visit to the authorize endpoint is stood in
//! for by [`FakeProvider::approve`], which checks the request and hands back
//! the callback the provider would redirect to. For trying the server by
//! hand, the authorize endpoint also works over HTTP and signs in whoever
//! [`FakeProvider::sign_in_everyone_as`] names (see `serve_a_fake_provider`
//! in `tests/auth.rs`).

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use axum::{
    Form, Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode, Uri, header},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::STANDARD, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{Duration, Utc};
use discurator_server::auth::oidc::{ExtraClaims, Settings};
use openidconnect::{
    AccessToken, Audience, ClientId, ClientSecret, EndUserEmail, EndUserName, IdToken,
    IdTokenClaims, IssuerUrl, JsonWebKeyId, LocalizedClaim, Nonce, PrivateSigningKey, RedirectUrl,
    StandardClaims, SubjectIdentifier,
    core::{
        CoreGenderClaim, CoreJweContentEncryptionAlgorithm, CoreJwsSigningAlgorithm,
        CoreRsaPrivateSigningKey,
    },
    url::Url,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;

pub const CLIENT_ID: &str = "discurator";
pub const CLIENT_SECRET: &str = "client-secret-for-tests";
pub const REDIRECT_URL: &str = "https://discurator.test/api/auth/callback";

const KEYS: [&str; 2] = [
    include_str!("../fixtures/oidc-test-key.pem"),
    include_str!("../fixtures/oidc-test-key-2.pem"),
];

/// Someone with an account at the provider.
#[derive(Clone)]
pub struct Person {
    pub subject: String,
    pub name: String,
    pub email: String,
    pub groups: Vec<String>,
}

impl Person {
    pub fn new(subject: &str, groups: &[&str]) -> Self {
        Self {
            subject: subject.to_owned(),
            name: format!("{subject} Example"),
            email: format!("{subject}@example.test"),
            groups: groups.iter().map(|group| (*group).to_owned()).collect(),
        }
    }
}

#[derive(Clone)]
pub struct FakeProvider {
    pub issuer: String,
    inner: Arc<Mutex<Inner>>,
}

struct Inner {
    issuer: String,
    /// Which of [`KEYS`] signs tokens and is published.
    key: usize,
    /// Leave the groups out of the ID token, for userinfo to supply.
    groups_in_userinfo_only: bool,
    grants: HashMap<String, Grant>,
    /// By access token.
    userinfo: HashMap<String, Value>,
    /// Requests per path, to see what the server fetched.
    hits: HashMap<String, usize>,
    /// Who the HTTP authorize endpoint signs in.
    everyone: Option<Person>,
}

struct Grant {
    person: Person,
    nonce: String,
    code_challenge: String,
    redirect_uri: String,
}

impl FakeProvider {
    pub async fn start() -> Self {
        Self::start_on(0).await
    }

    /// Listen on `port` on 127.0.0.1; 0 picks a free one.
    pub async fn start_on(port: u16) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
        let issuer = format!(
            "http://{}/application/o/discurator/",
            listener.local_addr().unwrap()
        );
        let inner = Arc::new(Mutex::new(Inner {
            issuer: issuer.clone(),
            key: 0,
            groups_in_userinfo_only: false,
            grants: HashMap::new(),
            userinfo: HashMap::new(),
            hits: HashMap::new(),
            everyone: None,
        }));
        let app = Router::new()
            .route(
                "/application/o/discurator/.well-known/openid-configuration",
                get(discovery),
            )
            .route("/application/o/discurator/authorize/", get(authorize))
            .route("/application/o/discurator/jwks/", get(jwks))
            .route("/application/o/discurator/token/", post(token))
            .route("/application/o/discurator/userinfo/", get(userinfo))
            .with_state(inner.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { issuer, inner }
    }

    /// The server's settings for this provider.
    pub fn settings(&self, required_group: &str) -> Settings {
        Settings {
            issuer: IssuerUrl::new(self.issuer.clone()).unwrap(),
            client_id: ClientId::new(CLIENT_ID.to_owned()),
            client_secret: ClientSecret::new(CLIENT_SECRET.to_owned()),
            redirect_url: RedirectUrl::new(REDIRECT_URL.to_owned()).unwrap(),
            groups_claim: "groups".to_owned(),
            required_group: required_group.to_owned(),
            admin_group: None,
            display_name: None,
        }
    }

    /// `person` signs in at the provider's authorize endpoint, reached at
    /// `authorize_url`. Returns the path and query of the callback the
    /// provider redirects the browser to.
    pub fn approve(&self, authorize_url: &str, person: &Person) -> String {
        let mut inner = self.inner.lock().unwrap();
        assert!(
            authorize_url.starts_with(&format!("{}authorize/", inner.issuer)),
            "{authorize_url}"
        );
        let redirect = grant(&mut inner, authorize_url, person);
        format!("{}?{}", redirect.path(), redirect.query().unwrap())
    }

    /// Have the HTTP authorize endpoint sign in `person` without asking.
    pub fn sign_in_everyone_as(&self, person: Person) {
        self.inner.lock().unwrap().everyone = Some(person);
    }

    /// Sign with, and publish, the other key from now on.
    pub fn rotate_key(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.key = 1 - inner.key;
    }

    pub fn put_groups_in_userinfo_only(&self) {
        self.inner.lock().unwrap().groups_in_userinfo_only = true;
    }

    pub fn hits(&self, path: &str) -> usize {
        let inner = self.inner.lock().unwrap();
        inner.hits.get(path).copied().unwrap_or(0)
    }
}

/// Record a grant of a code to `person` for the authorization request at
/// `authorize_url`, and return the redirect back to the client.
fn grant(inner: &mut Inner, authorize_url: &str, person: &Person) -> Url {
    let query: HashMap<_, _> = Url::parse(authorize_url)
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect();
    assert_eq!(query["response_type"], "code");
    assert_eq!(query["client_id"], CLIENT_ID);
    assert_eq!(query["code_challenge_method"], "S256");
    let scopes: Vec<_> = query["scope"].split(' ').collect();
    for scope in ["openid", "profile", "email"] {
        assert!(scopes.contains(&scope), "{scopes:?}");
    }
    let code = format!("code-{}", inner.grants.len());
    inner.grants.insert(
        code.clone(),
        Grant {
            person: person.clone(),
            nonce: query["nonce"].clone(),
            code_challenge: query["code_challenge"].clone(),
            redirect_uri: query["redirect_uri"].clone(),
        },
    );
    let mut redirect = Url::parse(&query["redirect_uri"]).unwrap();
    redirect
        .query_pairs_mut()
        .append_pair("code", &code)
        .append_pair("state", &query["state"]);
    redirect
}

/// The authorize endpoint over HTTP, for trying the server by hand.
async fn authorize(State(inner): State<Arc<Mutex<Inner>>>, uri: Uri) -> Response {
    let mut inner = inner.lock().unwrap();
    hit(&mut inner, "authorize");
    let Some(person) = inner.everyone.clone() else {
        return (StatusCode::FORBIDDEN, "nobody to sign in as").into_response();
    };
    let url = format!("{}authorize/?{}", inner.issuer, uri.query().unwrap_or(""));
    Redirect::to(grant(&mut inner, &url, &person).as_str()).into_response()
}

fn signing_key(index: usize) -> CoreRsaPrivateSigningKey {
    CoreRsaPrivateSigningKey::from_pem(KEYS[index], Some(JsonWebKeyId::new(format!("key-{index}"))))
        .unwrap()
}

fn hit(inner: &mut Inner, path: &str) {
    *inner.hits.entry(path.to_owned()).or_default() += 1;
}

async fn discovery(State(inner): State<Arc<Mutex<Inner>>>) -> Json<Value> {
    let mut inner = inner.lock().unwrap();
    hit(&mut inner, "discovery");
    let issuer = &inner.issuer;
    Json(json!({
        "issuer": issuer,
        "authorization_endpoint": format!("{issuer}authorize/"),
        "token_endpoint": format!("{issuer}token/"),
        "userinfo_endpoint": format!("{issuer}userinfo/"),
        "jwks_uri": format!("{issuer}jwks/"),
        "response_types_supported": ["code"],
        "subject_types_supported": ["public"],
        "id_token_signing_alg_values_supported": ["RS256"],
        "code_challenge_methods_supported": ["S256"],
    }))
}

async fn jwks(State(inner): State<Arc<Mutex<Inner>>>) -> Json<Value> {
    let mut inner = inner.lock().unwrap();
    hit(&mut inner, "jwks");
    Json(json!({ "keys": [signing_key(inner.key).as_verification_key()] }))
}

fn token_error(code: &str) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({ "error": code }))).into_response()
}

async fn token(
    State(inner): State<Arc<Mutex<Inner>>>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let mut inner = inner.lock().unwrap();
    hit(&mut inner, "token");

    // HTTP Basic client authentication, with form-encoded parts (RFC 6749
    // section 2.3.1).
    let expected = format!(
        "Basic {}",
        STANDARD.encode(format!("{CLIENT_ID}:{CLIENT_SECRET}"))
    );
    if headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        != Some(&expected)
    {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "invalid_client" })),
        )
            .into_response();
    }
    if form.get("grant_type").map(String::as_str) != Some("authorization_code") {
        return token_error("unsupported_grant_type");
    }
    let Some(grant) = form.get("code").and_then(|code| inner.grants.remove(code)) else {
        return token_error("invalid_grant");
    };
    if form.get("redirect_uri") != Some(&grant.redirect_uri) {
        return token_error("invalid_grant");
    }
    let Some(verifier) = form.get("code_verifier") else {
        return token_error("invalid_request");
    };
    if URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())) != grant.code_challenge {
        return token_error("invalid_grant");
    }

    let person = grant.person;
    let access_token = AccessToken::new(format!("access-{}", person.subject));
    let mut extra = serde_json::Map::new();
    if inner.groups_in_userinfo_only {
        inner.userinfo.insert(
            access_token.secret().clone(),
            json!({ "sub": person.subject, "groups": person.groups }),
        );
    } else {
        extra.insert("groups".to_owned(), json!(person.groups));
    }
    let now = Utc::now();
    let claims = IdTokenClaims::new(
        IssuerUrl::new(inner.issuer.clone()).unwrap(),
        vec![Audience::new(CLIENT_ID.to_owned())],
        now + Duration::minutes(5),
        now,
        StandardClaims::new(SubjectIdentifier::new(person.subject.clone()))
            .set_name(Some(LocalizedClaim::from(EndUserName::new(
                person.name.clone(),
            ))))
            .set_email(Some(EndUserEmail::new(person.email.clone()))),
        ExtraClaims(extra),
    )
    .set_nonce(Some(Nonce::new(grant.nonce)));
    let id_token = IdToken::<
        ExtraClaims,
        CoreGenderClaim,
        CoreJweContentEncryptionAlgorithm,
        CoreJwsSigningAlgorithm,
    >::new(
        claims,
        &signing_key(inner.key),
        CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha256,
        Some(&access_token),
        None,
    )
    .unwrap();
    Json(json!({
        "access_token": access_token.secret(),
        "token_type": "Bearer",
        "expires_in": 300,
        "id_token": id_token,
    }))
    .into_response()
}

async fn userinfo(State(inner): State<Arc<Mutex<Inner>>>, headers: HeaderMap) -> Response {
    let mut inner = inner.lock().unwrap();
    hit(&mut inner, "userinfo");
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    match token.and_then(|token| inner.userinfo.get(token)) {
        Some(claims) => Json(claims.clone()).into_response(),
        None => StatusCode::UNAUTHORIZED.into_response(),
    }
}
