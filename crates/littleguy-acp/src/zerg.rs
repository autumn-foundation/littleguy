//! The assistant of a Sprite, through zerg (zerg ADR
//! `an-editor-reaches-an-agent`).
//!
//! `lg-acp --zerg <url>` posts each request to `<url>/editor/v1/request`
//! with the editor token of `LG_EDITOR_TOKEN` as a bearer. zerg answers
//! with the lines of the assistant, one JSON value a line, as the socket
//! does. A refusal of zerg is one error line too.

use tokio::sync::mpsc;

use crate::daemon::{Daemon, DaemonError};
use crate::wire::{Line, Request, Response};

/// The path of the relay under the URL of zerg.
pub const RELAY_PATH: &str = "/editor/v1/request";

/// The environment variable that holds the editor token.
pub const TOKEN_ENV: &str = "LG_EDITOR_TOKEN";

/// The prefix of an editor token.
pub const TOKEN_PREFIX: &str = "zed.";

/// How long a connection to zerg may take to open.
const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Why the bridge cannot reach zerg as asked.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SetupError {
    /// The URL is not one that may carry the token.
    #[error("{0}")]
    Url(String),
    /// The token is missing or is not an editor token.
    #[error("{0}")]
    Token(String),
    /// The HTTP client did not start.
    #[error("the HTTP client did not start: {0}")]
    Client(String),
}

/// The relay URL of zerg at `url`. The token goes only over HTTPS, or
/// over HTTP to this machine.
///
/// # Errors
///
/// Returns an error for another scheme, a plain HTTP host elsewhere, or a
/// URL with a query or a fragment.
pub fn endpoint(url: &str) -> Result<String, SetupError> {
    let url = url.trim().trim_end_matches('/');
    let rest = if let Some(rest) = url.strip_prefix("https://") {
        rest
    } else if let Some(rest) = url.strip_prefix("http://") {
        let host = rest.split(['/', ':']).next().unwrap_or("");
        if !matches!(host, "localhost" | "127.0.0.1") {
            return Err(SetupError::Url(format!(
                "the editor token goes only over HTTPS, not to {url}"
            )));
        }
        rest
    } else {
        return Err(SetupError::Url(format!(
            "the zerg URL must start with https://, not {url:?}"
        )));
    };
    if rest.is_empty() || rest.starts_with('/') || rest.contains(['?', '#', '@']) {
        return Err(SetupError::Url(format!("not a zerg URL: {url}")));
    }
    Ok(format!("{url}{RELAY_PATH}"))
}

/// The editor token in `value`, from the environment.
///
/// # Errors
///
/// Returns an error when it is missing or is not an editor token.
pub fn token(value: Option<String>) -> Result<String, SetupError> {
    let value = value
        .map(|value| value.trim().to_owned())
        .unwrap_or_default();
    if value.is_empty() {
        return Err(SetupError::Token(format!(
            "set {TOKEN_ENV} to the token from the Editor page of the agent in zerg"
        )));
    }
    if !value.starts_with(TOKEN_PREFIX) {
        return Err(SetupError::Token(format!(
            "{TOKEN_ENV} is not an editor token: it starts with {TOKEN_PREFIX:?}"
        )));
    }
    Ok(value)
}

/// The bytes of a stream, cut at each newline.
#[derive(Debug, Default)]
pub struct LineBuffer(Vec<u8>);

impl LineBuffer {
    /// Adds `bytes`, and returns each whole line that they end. A blank
    /// line is left out.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        self.0.extend_from_slice(bytes);
        let mut lines = Vec::new();
        while let Some(end) = self.0.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = self.0.drain(..=end).collect();
            let text = String::from_utf8_lossy(&line).trim().to_owned();
            if !text.is_empty() {
                lines.push(text);
            }
        }
        lines
    }

    /// The text after the last newline, when the stream ends.
    #[must_use]
    pub fn rest(self) -> Option<String> {
        let text = String::from_utf8_lossy(&self.0).trim().to_owned();
        (!text.is_empty()).then_some(text)
    }
}

/// The answer of a refusal with `status` and `body`: the error line of
/// zerg, or the status when the body is not a line.
#[must_use]
pub fn refused(status: u16, body: &str) -> Response {
    match Response::parse(body.trim()) {
        Ok(response @ Response::Error { .. }) => response,
        _ => Response::Error {
            message: format!("zerg answered {status}: {}", body.trim()),
        },
    }
}

/// An agent on a Sprite, through zerg.
#[derive(Debug, Clone)]
pub struct Zerg {
    endpoint: String,
    token: String,
    client: reqwest::Client,
}

impl Zerg {
    /// The agent of `token` on zerg at `url`.
    ///
    /// # Errors
    ///
    /// Returns an error when the URL or the token is not valid, or the
    /// HTTP client does not start.
    pub fn new(url: &str, token: Option<String>) -> Result<Self, SetupError> {
        let endpoint = endpoint(url)?;
        let token = self::token(token)?;
        let client = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| SetupError::Client(error.to_string()))?;
        Ok(Self {
            endpoint,
            token,
            client,
        })
    }

    async fn send(&self, request: &Request) -> Result<reqwest::Response, DaemonError> {
        let body =
            serde_json::to_string(request).map_err(|e| DaemonError::Invalid(e.to_string()))?;
        self.client
            .post(&self.endpoint)
            .bearer_auth(&self.token)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body)
            .send()
            .await
            .map_err(|error| DaemonError::Unreachable(error.without_url().to_string()))
    }
}

/// Sends each line of `response` to `tx` until the response line.
async fn pass(mut response: reqwest::Response, tx: mpsc::Sender<Result<Line, DaemonError>>) {
    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        let _ = tx
            .send(Ok(Line::Response(refused(status.as_u16(), &body))))
            .await;
        return;
    }
    let mut buffer = LineBuffer::default();
    loop {
        let (texts, end) = match response.chunk().await {
            Ok(Some(bytes)) => (buffer.push(&bytes), false),
            Ok(None) => (
                std::mem::take(&mut buffer).rest().into_iter().collect(),
                true,
            ),
            Err(error) => {
                let error = DaemonError::Unreachable(error.without_url().to_string());
                let _ = tx.send(Err(error)).await;
                return;
            }
        };
        for text in texts {
            let line = Line::parse(&text).map_err(|e| DaemonError::Invalid(e.to_string()));
            let last = !matches!(line, Ok(Line::Piece(_)));
            if tx.send(line).await.is_err() || last {
                return;
            }
        }
        if end {
            let _ = tx.send(Err(DaemonError::Closed)).await;
            return;
        }
    }
}

impl Daemon for Zerg {
    async fn call(&self, request: Request) -> Result<Response, DaemonError> {
        let mut lines = self.stream(request).await?;
        while let Some(line) = lines.recv().await {
            if let Line::Response(response) = line? {
                return Ok(response);
            }
        }
        Err(DaemonError::Closed)
    }

    async fn stream(
        &self,
        request: Request,
    ) -> Result<mpsc::Receiver<Result<Line, DaemonError>>, DaemonError> {
        let response = self.send(&request).await?;
        let (tx, rx) = mpsc::channel(crate::bridge::STREAM_LINES);
        tokio::spawn(pass(response, tx));
        Ok(rx)
    }
}

#[cfg(test)]
mod tests;
