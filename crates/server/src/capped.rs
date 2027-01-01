//! Reading a response's body with a cap on its size. A client's timeout
//! bounds how long an answer may take, not how much of it there is, so
//! every body read from another service goes through [`read`]: one that says
//! it is longer than the cap is refused before any of it is read, and one
//! that doesn't say is refused once it passes the cap.

/// Why a body couldn't be read.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the answer is over the size limit of {limit} bytes")]
    TooLarge { limit: u64 },
    #[error("the answer stopped short")]
    Unreachable(#[source] reqwest::Error),
}

/// The body of `response`, at most `max_bytes` of it.
pub async fn read(mut response: reqwest::Response, max_bytes: u64) -> Result<Vec<u8>, Error> {
    let too_large = Error::TooLarge { limit: max_bytes };
    if response
        .content_length()
        .is_some_and(|length| length > max_bytes)
    {
        return Err(too_large);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(Error::Unreachable)? {
        if (bytes.len() + chunk.len()) as u64 > max_bytes {
            return Err(too_large);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use axum::{Router, body::Body, routing::get};
    use futures_util::stream;
    use tokio::net::TcpListener;

    use super::*;

    /// A server answering `/sized` with `size` bytes and a Content-Length,
    /// and `/streamed` with the same bytes in 1 KiB chunks and none.
    async fn serve(size: usize) -> String {
        let app = Router::new()
            .route("/sized", get(move || async move { vec![b'x'; size] }))
            .route(
                "/streamed",
                get(move || async move {
                    let chunks = vec![b'x'; size]
                        .chunks(1024)
                        .map(|chunk| Ok::<_, std::io::Error>(chunk.to_vec()))
                        .collect::<Vec<_>>();
                    Body::from_stream(stream::iter(chunks))
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{address}")
    }

    async fn fetch(url: &str, max_bytes: u64) -> Result<Vec<u8>, Error> {
        let response = reqwest::get(url).await.unwrap();
        read(response, max_bytes).await
    }

    #[tokio::test]
    async fn a_body_within_the_cap_is_read_whole() {
        let url = serve(10 * 1024).await;
        for path in ["sized", "streamed"] {
            let body = fetch(&format!("{url}/{path}"), 10 * 1024).await.unwrap();
            assert_eq!(body.len(), 10 * 1024, "{path}");
        }
    }

    #[tokio::test]
    async fn a_body_over_the_cap_is_refused() {
        let url = serve(10 * 1024 + 1).await;
        for path in ["sized", "streamed"] {
            let error = fetch(&format!("{url}/{path}"), 10 * 1024)
                .await
                .unwrap_err();
            assert!(
                matches!(error, Error::TooLarge { limit: 10240 }),
                "{path}: {error:?}"
            );
        }
    }

    /// The streamed answer has no Content-Length, so it is the running
    /// count that stops it, and long before the end.
    #[tokio::test]
    async fn a_body_without_a_length_is_stopped_at_the_cap() {
        let url = serve(8 * 1024 * 1024).await;
        let response = reqwest::get(format!("{url}/streamed")).await.unwrap();
        assert_eq!(response.content_length(), None);
        let error = read(response, 1024 * 1024).await.unwrap_err();
        assert!(matches!(error, Error::TooLarge { .. }), "{error:?}");
    }
}
