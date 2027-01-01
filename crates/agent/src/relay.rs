//! The server's side of a Transfer (#57): its spool, over HTTP with the
//! Agent's token. An `upload` sends a file there in pieces, carrying on
//! from what the server already has; a `download` fetches it from there,
//! carrying on from what is already beside its destination. The paths and
//! messages are the protocol's ([`TRANSFER_FILE_PATH`]).

use discurator_protocol::{TransferFileState, jobs::TRANSFER_FILE_PATH};

use crate::session::Target;

/// The server's Transfer spool, for one Agent.
#[derive(Clone, Debug)]
pub struct Relay {
    /// `http(s)://host[:port][/prefix]`.
    base: String,
    token: String,
    client: reqwest::Client,
}

impl Relay {
    /// The spool of the server `target` connects to.
    pub fn new(target: &Target) -> anyhow::Result<Self> {
        let url = target
            .url
            .strip_suffix(discurator_protocol::PATH)
            .unwrap_or(&target.url);
        let base = if let Some(rest) = url.strip_prefix("ws://") {
            format!("http://{rest}")
        } else if let Some(rest) = url.strip_prefix("wss://") {
            format!("https://{rest}")
        } else {
            url.to_owned()
        };
        let client = reqwest::Client::builder()
            .user_agent(concat!("discurator-agent/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(std::time::Duration::from_secs(10))
            .read_timeout(std::time::Duration::from_secs(120))
            .build()?;
        Ok(Self {
            base,
            token: target.token.clone(),
            client,
        })
    }

    fn url(&self, file: i64, rest: &str) -> String {
        format!(
            "{}{}{rest}",
            self.base,
            TRANSFER_FILE_PATH.replace("{id}", &file.to_string())
        )
    }

    /// How much of the file `file` the server has.
    pub async fn state(&self, file: i64) -> Result<TransferFileState, String> {
        let response = self
            .client
            .get(self.url(file, ""))
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|error| format!("couldn't reach the server: {error}"))?;
        answer(response).await
    }

    /// Send `bytes` of the file `file` from `offset` on; how much the
    /// server has then. A server that has another amount by now answers
    /// with that, to carry on from.
    pub async fn put(
        &self,
        file: i64,
        offset: u64,
        bytes: Vec<u8>,
    ) -> Result<TransferFileState, String> {
        let response = self
            .client
            .put(self.url(file, &format!("/content?offset={offset}")))
            .bearer_auth(&self.token)
            .header("content-type", "application/octet-stream")
            .body(bytes)
            .send()
            .await
            .map_err(|error| format!("couldn't send to the server: {error}"))?;
        if response.status() == reqwest::StatusCode::CONFLICT {
            return read(response).await;
        }
        answer(response).await
    }

    /// The file `file`'s bytes from `offset` on.
    pub async fn fetch(&self, file: i64, offset: u64) -> Result<reqwest::Response, String> {
        let response = self
            .client
            .get(self.url(file, "/content"))
            .bearer_auth(&self.token)
            .header("range", format!("bytes={offset}-"))
            .send()
            .await
            .map_err(|error| format!("couldn't reach the server: {error}"))?;
        if response.status().is_success() {
            Ok(response)
        } else {
            Err(refusal(response).await)
        }
    }
}

async fn answer(response: reqwest::Response) -> Result<TransferFileState, String> {
    if !response.status().is_success() {
        return Err(refusal(response).await);
    }
    read(response).await
}

async fn read(response: reqwest::Response) -> Result<TransferFileState, String> {
    let bytes = response
        .bytes()
        .await
        .map_err(|error| format!("the server's answer didn't come: {error}"))?;
    serde_json::from_slice(&bytes)
        .map_err(|error| format!("the server's answer didn't read: {error}"))
}

async fn refusal(response: reqwest::Response) -> String {
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    let message = serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|value| value["message"].as_str().map(str::to_owned))
        .unwrap_or(body);
    format!("the server answered {status}: {message}")
}
