//! The HTTP pieces that every remote model shares.

#[cfg(any(feature = "claude", feature = "openai"))]
use std::borrow::Cow;
use std::time::Duration;

use autumn_harvest_agent::{AgentError, ErrorKind};

/// How long a connection may take to open. A request has no time bound
/// of its own: the engine bounds each model call, and a model that thinks
/// long must not lose its work to a shorter bound here (ADR 0034).
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// The most bytes of one response body that a model reads.
pub const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;

/// A client with the connect timeout.
///
/// # Errors
///
/// A `Config` error when the client does not build, on the roots of the
/// system or on the bundled roots.
pub fn client() -> Result<reqwest::Client, AgentError> {
    build(|builder| builder)
}

#[cfg(feature = "chatgpt-plan")]
pub fn credential_client() -> Result<reqwest::Client, AgentError> {
    build(|builder| builder.redirect(reqwest::redirect::Policy::none()))
}

/// The builder of each model client: the connect timeout, on the
/// post-quantum provider.
fn builder() -> reqwest::ClientBuilder {
    // Reqwest panics without a provider. This one offers a post-quantum
    // key exchange first (issue #158).
    littleguy_core::tls::install_default();
    reqwest::Client::builder().connect_timeout(CONNECT_TIMEOUT)
}

/// Builds the client that `shape` makes of [`builder`]. A machine with no
/// CA bundle gets the bundled roots (issue #378), never a panic.
fn build(
    shape: impl Fn(reqwest::ClientBuilder) -> reqwest::ClientBuilder,
) -> Result<reqwest::Client, AgentError> {
    littleguy_core::tls::with_roots(|tls| {
        let builder = shape(builder());
        match tls {
            Some(config) => builder.tls_backend_preconfigured(config),
            None => builder,
        }
        .build()
    })
    .map_err(|error| {
        AgentError::new(
            ErrorKind::Config,
            format!("the HTTP client did not start: {error}"),
        )
    })
}

/// The two clients of a model: one that keeps its connections, and one
/// that opens a fresh connection for each request.
///
/// A Sprite pause drops each open connection (ADR 0051). On the wake, a
/// call that was in flight, or that took a pooled connection, fails before
/// any answer comes. [`Http::send`] sends such a call once more on the
/// fresh client, when the call is repeatable (ADR
/// `a-broken-call-sends-again`). The kernel `littleguy_core::resend`
/// decides.
///
/// A client that did not build keeps its error. Each request then returns
/// it, so a model with no HTTP client fails its calls and never panics.
#[derive(Debug, Clone)]
pub struct Http {
    /// The client of each first send. It keeps its connections.
    pooled: Result<reqwest::Client, AgentError>,
    /// The client of a resend. It keeps no idle connection, so each request
    /// opens a new one.
    fresh: Result<reqwest::Client, AgentError>,
}

impl Default for Http {
    fn default() -> Self {
        Self::new()
    }
}

impl Http {
    /// Both clients, with the connect timeout.
    #[must_use]
    pub fn new() -> Self {
        Self {
            pooled: client(),
            fresh: build(|builder| builder.pool_max_idle_per_host(0)),
        }
    }

    /// A request on the pooled client.
    ///
    /// # Errors
    ///
    /// The `Config` error of a client that did not build.
    pub fn request(
        &self,
        method: reqwest::Method,
        url: &str,
    ) -> Result<reqwest::RequestBuilder, AgentError> {
        Ok(self
            .pooled
            .as_ref()
            .map_err(Clone::clone)?
            .request(method, url))
    }

    /// A `POST` on the pooled client.
    ///
    /// # Errors
    ///
    /// The `Config` error of a client that did not build.
    pub fn post(&self, url: &str) -> Result<reqwest::RequestBuilder, AgentError> {
        self.request(reqwest::Method::POST, url)
    }

    /// Sends `request`. A send that fails before any answer goes once more
    /// on a fresh connection, when `repeatable`.
    ///
    /// # Errors
    ///
    /// Returns the error of the last send, or of a request that does not
    /// build.
    pub async fn send(
        &self,
        request: reqwest::RequestBuilder,
        repeatable: bool,
    ) -> reqwest::Result<reqwest::Response> {
        // The request carries the pooled client that made it.
        let (pooled, request) = request.build_split();
        let request = request?;
        // A streamed body cannot be copied. Every model body is JSON.
        let spare = request.try_clone();
        let error = match pooled.execute(request).await {
            Ok(response) => return Ok(response),
            Err(error) => error,
        };
        let broke = error.is_request() || error.is_connect();
        match spare {
            Some(spare)
                if littleguy_core::resend::resend(broke, error.is_timeout(), repeatable, 1) =>
            {
                tracing::info!(
                    %error,
                    "a call broke before any answer; it goes once more on a fresh connection"
                );
                match &self.fresh {
                    Ok(fresh) => fresh.execute(spare).await,
                    // The fresh client did not build: the first error stands.
                    Err(_) => Err(error),
                }
            }
            _ => Err(error),
        }
    }
}

/// Read at most [`MAX_BODY_BYTES`] of `response`.
///
/// # Errors
///
/// A lost connection is a `Transport` error. A longer body is a `Decode`
/// error.
pub async fn read_body(mut response: reqwest::Response) -> Result<String, AgentError> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| AgentError::new(ErrorKind::Transport, format!("response lost: {e}")))?
    {
        if bytes.len() + chunk.len() > MAX_BODY_BYTES {
            return Err(AgentError::new(
                ErrorKind::Decode,
                format!("the response is over {MAX_BODY_BYTES} bytes"),
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// The error kind of an HTTP status. A timeout, a conflict, a rate limit and
/// a server fault retry, as the SDKs retry them.
#[must_use]
pub const fn error_kind(status: u16) -> ErrorKind {
    match status {
        429 => ErrorKind::RateLimited,
        401 | 403 => ErrorKind::Authentication,
        408 | 409 | 500..=599 => ErrorKind::Unavailable,
        _ => ErrorKind::Provider,
    }
}

/// Splits a Server-Sent Events byte stream into the `data` of each event.
///
/// An event ends at a blank line. A line ends at `\r\n`, `\n` or `\r`. A
/// network chunk can end inside a line, inside a `\r\n` pair or inside a
/// multi-byte character. So the parser keeps bytes, and it decodes a line
/// only when the line is whole. The rest waits for the next chunk.
///
/// A model sends an event for each token or few, so the parser copies the
/// data of an event once.
#[cfg(any(feature = "claude", feature = "openai"))]
#[derive(Debug, Default)]
pub struct SseFrames {
    /// The bytes of a line that is not whole yet.
    pending: Vec<u8>,
    /// The `data` lines of the event that is not whole yet, joined with
    /// `\n`. `None` before the first one.
    data: Option<String>,
    /// The last chunk ended with `\r`. A `\n` at the start of the next
    /// chunk is the rest of that line end.
    after_cr: bool,
}

#[cfg(any(feature = "claude", feature = "openai"))]
impl SseFrames {
    /// Add `bytes`. Returns the data of each event that they complete.
    pub fn push(&mut self, mut bytes: &[u8]) -> Vec<String> {
        if self.after_cr && !bytes.is_empty() {
            self.after_cr = false;
            bytes = bytes.strip_prefix(b"\n").unwrap_or(bytes);
        }
        self.pending.extend_from_slice(bytes);
        let mut out = Vec::new();
        let mut start = 0;
        while let Some(at) = self.pending[start..]
            .iter()
            .position(|byte| matches!(byte, b'\n' | b'\r'))
        {
            let end = start + at;
            let mut next = end + 1;
            if self.pending[end] == b'\r' {
                match self.pending.get(next) {
                    Some(b'\n') => next += 1,
                    Some(_) => {}
                    // The `\n` of a `\r\n` pair can come in the next chunk.
                    None => self.after_cr = true,
                }
            }
            take_line(&mut self.data, &self.pending[start..end], &mut out);
            start = next;
        }
        self.pending.drain(..start);
        out
    }

    /// The data of an event that the stream ended without a blank line.
    pub fn end(&mut self) -> Vec<String> {
        let rest = std::mem::take(&mut self.pending);
        self.after_cr = false;
        let mut out = Vec::new();
        if !rest.is_empty() {
            take_line(&mut self.data, &rest, &mut out);
        }
        take_line(&mut self.data, b"", &mut out);
        out
    }
}

/// Applies one whole line to the `data` of its event. A blank line ends the
/// event and moves its data to `out`.
#[cfg(any(feature = "claude", feature = "openai"))]
fn take_line(data: &mut Option<String>, line: &[u8], out: &mut Vec<String>) {
    if line.is_empty() {
        out.extend(data.take());
    } else if let Some(more) = line.strip_prefix(b"data:") {
        let more = more.strip_prefix(b" ").unwrap_or(more);
        // The check of a whole line is far cheaper than the lossy decode,
        // which only a line that is not UTF-8 needs.
        let more =
            std::str::from_utf8(more).map_or_else(|_| String::from_utf8_lossy(more), Cow::Borrowed);
        match data {
            Some(data) => {
                data.push('\n');
                data.push_str(&more);
            }
            None => *data = Some(more.into_owned()),
        }
    }
}

/// A JSON string of a stream event. It borrows from the event when no
/// character of it is escaped.
///
/// The adapters read the events that carry the pieces of an answer into
/// types of these, and not into a [`serde_json::Value`]: a value allocates
/// a map, a key and a string for each field, also for the fields that no
/// adapter reads.
#[cfg(any(feature = "claude", feature = "openai"))]
#[derive(Debug, serde::Deserialize)]
pub struct Text<'a>(#[serde(borrow)] Cow<'a, str>);

#[cfg(any(feature = "claude", feature = "openai"))]
impl<'a> Text<'a> {
    /// The string of `value`, or `None` when it is no string.
    pub fn of(value: &'a serde_json::Value) -> Option<Self> {
        value.as_str().map(|text| Self(Cow::Borrowed(text)))
    }
}

#[cfg(feature = "openai")]
impl From<String> for Text<'_> {
    fn from(text: String) -> Self {
        Self(Cow::Owned(text))
    }
}

#[cfg(any(feature = "claude", feature = "openai"))]
impl std::ops::Deref for Text<'_> {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0
    }
}

#[cfg(all(test, any(feature = "claude", feature = "openai")))]
mod tests {
    use super::*;

    #[test]
    fn sse_frames_join_data_lines_and_skip_comments() {
        let mut frames = SseFrames::default();
        assert_eq!(
            frames.push(b": ping\n\nevent: a\r\ndata: 1"),
            Vec::<String>::new()
        );
        assert_eq!(frames.push(b"\r\ndata: 2\r\n\r\n"), ["1\n2"]);
        assert_eq!(frames.push(b"data: 3"), Vec::<String>::new());
        assert_eq!(frames.end(), ["3"]);
    }

    #[test]
    fn a_line_that_is_not_utf8_keeps_the_rest_and_an_empty_line_counts() {
        let mut frames = SseFrames::default();
        assert_eq!(frames.push(b"data: a\xffb\n\n"), ["a\u{fffd}b"]);
        assert_eq!(frames.push(b"data:\ndata: x\n\n"), ["\nx"]);
        assert_eq!(frames.push(b"data\n\ndata:\n\n\n"), [""]);
    }

    #[test]
    fn a_line_end_split_across_chunks_or_a_bare_cr_ends_a_line_once() {
        let mut frames = SseFrames::default();
        // A `\r\n` pair split over two chunks is one line end.
        assert_eq!(frames.push(b"data: 1\r"), Vec::<String>::new());
        assert_eq!(frames.push(b"\ndata: 2\r"), Vec::<String>::new());
        assert_eq!(frames.push(b"\n\r"), ["1\n2"]);
        assert_eq!(frames.push(b"\n"), Vec::<String>::new());
        // A bare `\r` ends a line, and a blank one ends the event.
        assert_eq!(frames.push(b"data: 3\rdata: 4\r\r"), ["3\n4"]);
        assert_eq!(frames.end(), Vec::<String>::new());
    }
}

#[cfg(test)]
mod resend {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::Http;

    /// A server that closes its first `broken` connections under the
    /// request, as a pause does, and answers 200 on each later one. Returns
    /// its URL and the count of connections.
    async fn server(broken: usize) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let count = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&count);
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let n = seen.fetch_add(1, Ordering::SeqCst);
                let mut buf = vec![0_u8; 8192];
                let _ = stream.read(&mut buf).await;
                if n >= broken {
                    let _ = stream
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                        )
                        .await;
                }
                // A broken connection drops here with no answer.
            }
        });
        (url, count)
    }

    #[tokio::test]
    async fn a_broken_call_goes_once_more_on_a_fresh_connection() {
        let (url, count) = server(1).await;
        let http = Http::new();
        let response = http
            .send(
                http.post(&url).unwrap().json(&serde_json::json!({"a": 1})),
                true,
            )
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), 200);
        assert_eq!(count.load(Ordering::SeqCst), 2, "one resend");
    }

    #[tokio::test]
    async fn a_call_that_is_not_repeatable_goes_once() {
        let (url, count) = server(1).await;
        let http = Http::new();
        let error = http
            .send(
                http.post(&url).unwrap().json(&serde_json::json!({"a": 1})),
                false,
            )
            .await
            .unwrap_err();
        assert!(error.is_request(), "{error}");
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_second_break_ends_the_call() {
        let (url, count) = server(5).await;
        let http = Http::new();
        let error = http
            .send(http.request(reqwest::Method::GET, &url).unwrap(), true)
            .await
            .unwrap_err();
        assert!(error.is_request(), "{error}");
        assert_eq!(count.load(Ordering::SeqCst), 2, "two sends at most");
    }

    #[tokio::test]
    async fn an_answer_goes_once() {
        let (url, count) = server(0).await;
        let http = Http::default();
        let response = http
            .send(http.request(reqwest::Method::GET, &url).unwrap(), true)
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), 200);
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }
}

#[cfg(test)]
mod pq_tls {
    /// A model client offers a post-quantum key exchange first (issue #158).
    #[test]
    fn the_client_installs_the_post_quantum_provider() {
        let _client = super::client();
        assert!(littleguy_core::tls::default_prefers_post_quantum());
    }
}
