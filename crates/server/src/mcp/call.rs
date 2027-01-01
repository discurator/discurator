//! A tool call's requests to the REST API, made in-process through the
//! server's own router as the caller's User, and its errors.

use std::sync::{Arc, Mutex};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{HeaderValue, Method, Request, StatusCode, header},
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tower::ServiceExt;

use super::Caller;
use crate::{AppState, auth::User, history};

/// The most of a response body a tool reads.
const BODY_LIMIT: usize = 16 * 1024 * 1024;

/// One tool call: what it acts as, and the requests it has made. Cheap to
/// clone: every clone is the same call.
#[derive(Clone)]
pub struct Call {
    inner: Arc<Inner>,
}

struct Inner {
    state: AppState,
    rest: Router,
    caller: Caller,
    /// Who its changes are by: the User, the token and the tool, in one
    /// Change set however many requests it makes.
    author: history::Author,
    /// The changing requests made so far (`PUT /api/releases/3`), for the
    /// log.
    changes: Mutex<Vec<String>>,
}

/// What the REST API answered.
#[derive(Debug, Clone)]
pub struct Answer {
    pub status: StatusCode,
    /// Its `ETag`: the revision of what it answered, where it has one.
    pub etag: Option<String>,
    /// Its JSON, a string for a body that isn't JSON, or `null` for none.
    pub body: Value,
}

impl Answer {
    /// The body, when the status is a success; otherwise the API's error.
    pub fn ok(self) -> Result<Value, ToolError> {
        if self.status.is_success() {
            Ok(self.body)
        } else {
            Err(ToolError::from_answer(&self))
        }
    }
}

impl Call {
    pub(super) fn new(state: AppState, rest: Router, caller: Caller, tool: &str) -> Self {
        let author = history::Author::mcp(&caller.delegated.user, &caller.delegated.token, tool);
        Self {
            inner: Arc::new(Inner {
                state,
                rest,
                caller,
                author,
                changes: Mutex::new(Vec::new()),
            }),
        }
    }

    /// The User the call acts as.
    pub fn user(&self) -> &User {
        &self.inner.caller.delegated.user
    }

    /// Who is calling, and how.
    pub fn caller(&self) -> &Caller {
        &self.inner.caller
    }

    /// The server's state, for what isn't behind a REST route: the
    /// binary's and the configuration's own facts (`server_info`).
    pub fn state(&self) -> &AppState {
        &self.inner.state
    }

    /// `path`'s page in the web app (`/releases/3`), as a full URL.
    pub fn url(&self, path: &str) -> String {
        format!("{}{path}", self.inner.caller.origin)
    }

    /// The changing requests made so far, for the log.
    pub(super) fn changes(&self) -> Vec<String> {
        self.inner
            .changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Ask the REST API `method path`, with `query` (an object of scalars
    /// or arrays of them, repeated) and a JSON `body`, sending `If-Match:
    /// if_match` when given. Any status is an [`Answer`]; only a failure to
    /// ask at all is an error.
    pub async fn request(
        &self,
        method: Method,
        path: &str,
        query: Option<&Value>,
        body: Option<&Value>,
        if_match: Option<&str>,
    ) -> Result<Answer, ToolError> {
        let mut uri = path.to_owned();
        if let Some(query) = query.and_then(query_string)
            && !query.is_empty()
        {
            uri.push('?');
            uri.push_str(&query);
        }
        if method != Method::GET && method != Method::HEAD {
            self.inner
                .changes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(format!("{method} {path}"));
        }
        let mut request = Request::builder().method(method).uri(&uri);
        if let Some(revision) = if_match {
            let value = HeaderValue::from_str(revision)
                .map_err(|_| ToolError::bad_request("the revision isn't a valid header value"))?;
            request = request.header(header::IF_MATCH, value);
        }
        let body = match body {
            Some(body) => {
                request = request.header(header::CONTENT_TYPE, "application/json");
                Body::from(body.to_string())
            }
            None => Body::empty(),
        };
        let mut request = request.body(body).map_err(|error| {
            ToolError::bad_request(format!("{uri} isn't a valid path: {error}"))
        })?;
        request
            .extensions_mut()
            .insert(self.inner.caller.delegated.clone());
        request.extensions_mut().insert(self.inner.author.clone());
        let response = self
            .inner
            .rest
            .clone()
            .oneshot(request)
            .await
            .unwrap_or_else(|never| match never {});
        let status = response.status();
        let etag = response
            .headers()
            .get(header::ETAG)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let json = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.starts_with("application/json"));
        let bytes = to_bytes(response.into_body(), BODY_LIMIT)
            .await
            .map_err(|error| ToolError::internal(format!("reading {uri}'s answer: {error}")))?;
        let body = if bytes.is_empty() {
            Value::Null
        } else if json {
            serde_json::from_slice(&bytes)
                .map_err(|error| ToolError::internal(format!("{uri} answered bad JSON: {error}")))?
        } else {
            match String::from_utf8(bytes.to_vec()) {
                Ok(text) => Value::String(text),
                Err(_) => Value::String(format!("({} bytes that aren't text)", bytes.len())),
            }
        };
        Ok(Answer { status, etag, body })
    }

    /// `GET path?query`'s body, or the API's error.
    pub async fn get(&self, path: &str, query: &impl Serialize) -> Result<Value, ToolError> {
        let query = serde_json::to_value(query).map_err(ToolError::internal)?;
        self.request(Method::GET, path, Some(&query), None, None)
            .await?
            .ok()
    }

    /// `GET path`'s body, with no query, or the API's error.
    pub async fn read(&self, path: impl Into<String>) -> Result<Value, ToolError> {
        let path = path.into();
        self.request(Method::GET, &path, None, None, None)
            .await?
            .ok()
    }

    /// `GET path`'s body and its revision (`ETag`), or the API's error.
    pub async fn get_with_revision(
        &self,
        path: &str,
    ) -> Result<(Value, Option<String>), ToolError> {
        let answer = self.request(Method::GET, path, None, None, None).await?;
        let etag = answer.etag.clone();
        Ok((answer.ok()?, etag))
    }

    /// `POST path` with `body`, or the API's error.
    pub async fn post(&self, path: &str, body: &impl Serialize) -> Result<Value, ToolError> {
        let body = serde_json::to_value(body).map_err(ToolError::internal)?;
        self.request(Method::POST, path, None, Some(&body), None)
            .await?
            .ok()
    }

    /// `PUT path` with `body`, made on `revision` (`If-Match`). The answer
    /// whatever it is, so a 412 can be told apart.
    pub async fn put_if_match(
        &self,
        path: &str,
        revision: &str,
        body: &impl Serialize,
    ) -> Result<Answer, ToolError> {
        let body = serde_json::to_value(body).map_err(ToolError::internal)?;
        self.request(Method::PUT, path, None, Some(&body), Some(revision))
            .await
    }

    /// `PATCH path` with `body`, or the API's error.
    pub async fn patch(&self, path: &str, body: &impl Serialize) -> Result<Value, ToolError> {
        let body = serde_json::to_value(body).map_err(ToolError::internal)?;
        self.request(Method::PATCH, path, None, Some(&body), None)
            .await?
            .ok()
    }

    /// `DELETE path`, or the API's error.
    pub async fn delete(&self, path: &str) -> Result<Value, ToolError> {
        self.request(Method::DELETE, path, None, None, None)
            .await?
            .ok()
    }
}

/// `query`, an object, as a query string: arrays repeat their key, `null`s
/// are left out. `None` for anything but an object.
fn query_string(query: &Value) -> Option<String> {
    let object = query.as_object()?;
    let mut out = url::form_urlencoded::Serializer::new(String::new());
    for (key, value) in object {
        let values = match value {
            Value::Array(values) => values.iter().collect(),
            value => vec![value],
        };
        for value in values {
            match value {
                Value::Null => {}
                Value::String(text) => {
                    out.append_pair(key, text);
                }
                other => {
                    out.append_pair(key, &other.to_string());
                }
            }
        }
    }
    Some(out.finish())
}

/// Why a tool failed, as the agent is told: the API's `code` and `message`
/// (`precondition_failed`, `forbidden`, …), with the HTTP status the REST
/// API answered and anything more the tool adds.
#[derive(Debug, Clone)]
pub struct ToolError {
    pub code: String,
    pub message: String,
    pub status: Option<u16>,
    /// More for the agent, such as the current revision after a conflict.
    pub details: Option<Value>,
}

impl ToolError {
    fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_owned(),
            message: message.into(),
            status: None,
            details: None,
        }
    }

    /// The arguments are wrong.
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new("bad_request", message)
    }

    /// The caller may not do this.
    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new("forbidden", message)
    }

    /// Something unexpected, logged.
    pub fn internal(error: impl std::fmt::Display) -> Self {
        tracing::error!(error = %error, "an MCP tool failed");
        Self::new("internal", "internal error")
    }

    /// The API's error in `answer`'s body (`{code, message}`), or its
    /// status when the body isn't one.
    pub fn from_answer(answer: &Answer) -> Self {
        let code = answer.body["code"].as_str().unwrap_or("error");
        let message = answer.body["message"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| format!("the API answered {}", answer.status));
        Self {
            status: Some(answer.status.as_u16()),
            ..Self::new(code, message)
        }
    }

    /// With `details` added.
    pub fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }

    /// The tool result's structured content.
    pub fn into_value(self) -> Value {
        let mut value = json!({"code": self.code, "message": self.message});
        if let Some(status) = self.status {
            value["status"] = json!(status);
        }
        if let Some(details) = self.details {
            value["details"] = details;
        }
        value
    }
}

/// Read a tool's arguments as `T`: `bad_request` saying what is wrong
/// with them otherwise.
pub fn arguments<T: DeserializeOwned>(arguments: Value) -> Result<T, ToolError> {
    serde_json::from_value(arguments)
        .map_err(|error| ToolError::bad_request(format!("bad arguments: {error}")))
}
