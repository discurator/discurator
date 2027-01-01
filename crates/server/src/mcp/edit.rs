//! Editing part of an object (#463): the REST API saves whole objects, so a
//! tool that changes only some fields reads the object, changes those
//! fields, and saves it on the revision it read (`If-Match`, `revision.rs`).
//!
//! If someone else saved in between (412), it reads again and retries once,
//! still changing only the fields given. A call that passes `revision` is
//! strict: an object no longer at that revision comes back as a conflict,
//! with the current revision, and nothing is retried.

use std::future::Future;

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};

use super::{Answer, Call, ToolError};

/// What [`edit`] asks the REST API through: a [`Call`], or a script in the
/// tests.
pub trait Rest {
    fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        if_match: Option<&str>,
    ) -> impl Future<Output = Result<Answer, ToolError>> + Send;
}

impl Rest for Call {
    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        if_match: Option<&str>,
    ) -> Result<Answer, ToolError> {
        Call::request(self, method, path, None, body, if_match).await
    }
}

/// A revision as `If-Match` sends it: `"3"`.
fn quoted(revision: i64) -> String {
    format!("\"{revision}\"")
}

/// The conflict a strict edit reports: the API's `precondition_failed`,
/// with the object's revision now.
fn conflict(given: i64, current: &Value) -> ToolError {
    ToolError {
        code: "precondition_failed".to_owned(),
        message: format!(
            "it has changed since revision {given}: read it again, and make the change on what \
             it is now"
        ),
        status: Some(StatusCode::PRECONDITION_FAILED.as_u16()),
        details: Some(json!({"current_revision": current["revision"]})),
    }
}

/// Change the object at `path` (`/api/copies/3`): read it, make the body to
/// save with `change` (the object as read, to the REST API's input with the
/// given fields changed), and `PUT` it on the revision read. Retries once
/// after another's save, unless `revision` makes it strict. The object as
/// saved, or the API's error.
pub async fn edit<R: Rest>(
    rest: &R,
    path: &str,
    revision: Option<i64>,
    change: impl Fn(&Value) -> Result<Value, ToolError>,
) -> Result<Value, ToolError> {
    for attempt in 0..2 {
        let read = rest.request(Method::GET, path, None, None).await?.ok()?;
        let at = read["revision"]
            .as_i64()
            .ok_or_else(|| ToolError::internal(format!("{path} has no revision")))?;
        if let Some(given) = revision
            && given != at
        {
            return Err(conflict(given, &read));
        }
        let body = change(&read)?;
        let saved = rest
            .request(Method::PUT, path, Some(&body), Some(&quoted(at)))
            .await?;
        if saved.status != StatusCode::PRECONDITION_FAILED {
            return saved.ok();
        }
        if let Some(given) = revision {
            let now = rest.request(Method::GET, path, None, None).await?.ok()?;
            return Err(conflict(given, &now));
        }
        if attempt == 1 {
            return Err(ToolError::from_answer(&saved));
        }
    }
    unreachable!("the loop returns")
}

/// A field to change: absent (`None`), cleared (`Some(None)`), or set.
pub type Change<T> = Option<Option<T>>;

/// Deserialize a field that may be given as `null` into `Some(None)`, so a
/// [`Change`] tells "clear it" from "leave it".
pub fn given<'de, T, D>(deserializer: D) -> Result<Change<T>, D::Error>
where
    T: serde::Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    serde::Deserialize::deserialize(deserializer).map(Some)
}

/// Set `field` in `body` to `change`, when it is given.
pub fn apply<T: serde::Serialize>(body: &mut Value, field: &str, change: &Change<T>) {
    if let Some(value) = change {
        body[field] = json!(value);
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::VecDeque, sync::Mutex};

    use super::*;

    /// A request a [`Script`] was sent: its method, `If-Match` and body.
    type Asked = (Method, Option<String>, Option<Value>);

    /// The REST API as a script: each request takes the next answer, and is
    /// recorded.
    struct Script {
        answers: Mutex<VecDeque<Answer>>,
        asked: Mutex<Vec<Asked>>,
    }

    impl Script {
        fn new(answers: Vec<(StatusCode, Value)>) -> Self {
            Self {
                answers: Mutex::new(
                    answers
                        .into_iter()
                        .map(|(status, body)| Answer {
                            status,
                            etag: None,
                            body,
                        })
                        .collect(),
                ),
                asked: Mutex::new(Vec::new()),
            }
        }
    }

    impl Rest for Script {
        async fn request(
            &self,
            method: Method,
            _path: &str,
            body: Option<&Value>,
            if_match: Option<&str>,
        ) -> Result<Answer, ToolError> {
            self.asked
                .lock()
                .unwrap()
                .push((method, if_match.map(str::to_owned), body.cloned()));
            Ok(self.answers.lock().unwrap().pop_front().expect("an answer"))
        }
    }

    fn object(revision: i64, name: &str, notes: &str) -> Value {
        json!({"revision": revision, "name": name, "notes": notes})
    }

    /// The body to save: the name changed, the rest as read.
    fn rename(read: &Value) -> Result<Value, ToolError> {
        Ok(json!({"name": "New", "notes": read["notes"]}))
    }

    #[tokio::test]
    async fn another_save_in_between_is_read_again_and_the_change_made_on_it() {
        let script = Script::new(vec![
            (StatusCode::OK, object(1, "Old", "theirs before")),
            (
                StatusCode::PRECONDITION_FAILED,
                json!({"code": "precondition_failed"}),
            ),
            (StatusCode::OK, object(2, "Old", "theirs after")),
            (StatusCode::OK, object(3, "New", "theirs after")),
        ]);
        let saved = edit(&script, "/api/things/1", None, rename).await.unwrap();
        assert_eq!(saved["revision"], 3);
        let asked = script.asked.lock().unwrap();
        assert_eq!(asked.len(), 4);
        assert_eq!(asked[1].1.as_deref(), Some("\"1\""));
        // The retry saves on the newer revision, keeping their change.
        assert_eq!(asked[3].1.as_deref(), Some("\"2\""));
        assert_eq!(
            asked[3].2,
            Some(json!({"name": "New", "notes": "theirs after"}))
        );
    }

    #[tokio::test]
    async fn it_retries_only_once() {
        let script = Script::new(vec![
            (StatusCode::OK, object(1, "Old", "")),
            (
                StatusCode::PRECONDITION_FAILED,
                json!({"code": "precondition_failed", "message": "changed"}),
            ),
            (StatusCode::OK, object(2, "Old", "")),
            (
                StatusCode::PRECONDITION_FAILED,
                json!({"code": "precondition_failed", "message": "changed"}),
            ),
        ]);
        let error = edit(&script, "/api/things/1", None, rename)
            .await
            .unwrap_err();
        assert_eq!(error.code, "precondition_failed");
        assert_eq!(script.asked.lock().unwrap().len(), 4);
    }

    #[tokio::test]
    async fn a_strict_edit_is_a_conflict_with_the_current_revision() {
        // Already changed when read: nothing is saved.
        let script = Script::new(vec![(StatusCode::OK, object(2, "Old", ""))]);
        let error = edit(&script, "/api/things/1", Some(1), rename)
            .await
            .unwrap_err();
        assert_eq!(error.code, "precondition_failed");
        assert_eq!(error.details, Some(json!({"current_revision": 2})));
        assert_eq!(script.asked.lock().unwrap().len(), 1);

        // Changed between the read and the save: not retried.
        let script = Script::new(vec![
            (StatusCode::OK, object(1, "Old", "")),
            (
                StatusCode::PRECONDITION_FAILED,
                json!({"code": "precondition_failed"}),
            ),
            (StatusCode::OK, object(2, "Old", "")),
        ]);
        let error = edit(&script, "/api/things/1", Some(1), rename)
            .await
            .unwrap_err();
        assert_eq!(error.details, Some(json!({"current_revision": 2})));
        let asked = script.asked.lock().unwrap();
        assert_eq!(asked.len(), 3);
        assert_eq!(asked[2].0, Method::GET);
    }

    #[tokio::test]
    async fn another_error_comes_back_as_it_is() {
        let script = Script::new(vec![
            (StatusCode::OK, object(1, "Old", "")),
            (
                StatusCode::BAD_REQUEST,
                json!({"code": "bad_request", "message": "the name is empty"}),
            ),
        ]);
        let error = edit(&script, "/api/things/1", None, rename)
            .await
            .unwrap_err();
        assert_eq!(error.code, "bad_request");
        assert_eq!(error.message, "the name is empty");
        assert_eq!(error.status, Some(400));
    }
}
