//! The context window of the main model (ADR
//! `the-window-of-the-model-bounds-the-op`).
//!
//! With no `max_request_bytes`, the request cap of the assistant follows
//! the window of its model: three bytes for each token. A model refuses a
//! request over its window before any reset is due under the engine cap of
//! 2 MiB, and the op loses its work. So the cap must follow the window.
//!
//! The window is a fact of the model, so no config key sets it. It comes
//! from one of two places, in this order:
//!
//! 1. The model list of OpenRouter, for `--model openrouter`. The daemon
//!    reads it at start and keeps it in its data folder for a day, so a
//!    restart reads no network. With `--base-url`, it asks that server
//!    first. A relay may serve the model calls only, so when that server
//!    has no such list, the daemon reads the list of OpenRouter itself.
//! 2. The table of `littleguy_core::memory_room::window_tokens`.
//!
//! A model in neither place gets [`DEFAULT_WINDOW_TOKENS`], one million
//! tokens, the window of most current models. `max_request_bytes` still
//! bounds the cap for a model with less.
//!
//! A `[model]` change applies at the next start, so the window of one
//! process never changes.

use std::collections::HashMap;
#[cfg(feature = "openai")]
use std::path::Path;
#[cfg(feature = "openai")]
use std::time::Duration;

#[cfg(feature = "openai")]
use littleguy_models::openai::OPENROUTER_BASE_URL;
#[cfg(feature = "openai")]
use littleguy_models::windows::fetch_openrouter;
use littleguy_models::windows::window_in;
#[cfg(feature = "openai")]
use serde::{Deserialize, Serialize};

#[cfg(feature = "openai")]
/// The file of the model list in the data folder.
pub const CACHE_FILE: &str = "openrouter-models.json";

#[cfg(feature = "openai")]
/// How long a kept model list stays fresh.
pub const CACHE_FOR: Duration = Duration::from_hours(24);

#[cfg(feature = "openai")]
/// The longest wait for the model list at start. A start never waits
/// longer for a window: the table then answers, or the engine cap stays.
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(10);

/// The window of a model that neither the list nor the table knows, in
/// tokens. Most current models have one million. The engine payload cap
/// still bounds the request cap below it.
pub const DEFAULT_WINDOW_TOKENS: u64 = 1_000_000;

/// Where the window came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The model list of OpenRouter.
    OpenRouter,
    /// The table of lg.
    Table,
    /// Neither knew the model, so the default applies.
    Default,
}

impl Source {
    /// The name of the source, as `config_summary` shows it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::OpenRouter => "openrouter",
            Self::Table => "table",
            Self::Default => "default",
        }
    }
}

/// The window of the main model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    /// The window, in tokens.
    pub tokens: u64,
    /// Where it came from.
    pub source: Source,
}

/// The window from the model list `listed` or the table, for the model
/// `name`, or the default window when neither knows it.
#[must_use]
pub fn resolve_or_default(name: Option<&str>, listed: Option<&HashMap<String, u64>>) -> Window {
    resolve(name, listed).unwrap_or(Window {
        tokens: DEFAULT_WINDOW_TOKENS,
        source: Source::Default,
    })
}

/// The window from the model list `listed` or the table, for the model
/// `name`. The list counts the answer of a GPT-5 model too, so the window
/// is the part of it that the model takes as input.
#[must_use]
pub fn resolve(name: Option<&str>, listed: Option<&HashMap<String, u64>>) -> Option<Window> {
    let name = name?;
    if let Some(tokens) = listed.and_then(|listed| window_in(listed, name)) {
        return Some(Window {
            tokens: littleguy_core::memory_room::input_tokens(name, tokens),
            source: Source::OpenRouter,
        });
    }
    littleguy_core::memory_room::window_tokens(name).map(|tokens| Window {
        tokens,
        source: Source::Table,
    })
}

#[cfg(feature = "openai")]
/// A kept model list.
#[derive(Debug, Serialize, Deserialize)]
struct Kept {
    /// When the list was read, in epoch milliseconds.
    read_ms: i64,
    /// The base URL whose list this start asked for, as a digest: a base
    /// URL may hold a secret. `None` is OpenRouter itself.
    #[serde(default)]
    base: Option<String>,
    /// The window of each model, by its id.
    windows: HashMap<String, u64>,
}

#[cfg(feature = "openai")]
/// The digest of the base URL `base`, as the kept list names it.
fn base_digest(base: &str) -> String {
    format!("{:016x}", crate::fnv::fnv1a(base))
}

#[cfg(feature = "openai")]
/// The kept list in `folder` for `base`, when it is younger than
/// [`CACHE_FOR`] at `now_ms`.
fn kept(folder: &Path, base: Option<&str>, now_ms: i64) -> Option<HashMap<String, u64>> {
    let text = std::fs::read_to_string(folder.join(CACHE_FILE)).ok()?;
    let kept: Kept = serde_json::from_str(&text).ok()?;
    let age = now_ms.checked_sub(kept.read_ms)?;
    let fresh = i64::try_from(CACHE_FOR.as_millis()).unwrap_or(i64::MAX);
    ((0..fresh).contains(&age) && kept.base == base.map(base_digest)).then_some(kept.windows)
}

#[cfg(feature = "openai")]
/// Keeps `windows`, read for `base` at `now_ms`, in `folder`. A failed
/// write only costs a read at the next start.
fn keep(folder: &Path, base: Option<&str>, windows: &HashMap<String, u64>, now_ms: i64) {
    let kept = Kept {
        read_ms: now_ms,
        base: base.map(base_digest),
        windows: windows.clone(),
    };
    let written = serde_json::to_vec(&kept)
        .map_err(std::io::Error::other)
        .and_then(|bytes| std::fs::write(folder.join(CACHE_FILE), bytes));
    if let Err(error) = written {
        tracing::warn!(%error, "the model list of OpenRouter was not kept");
    }
}

/// The model list of OpenRouter: the kept one in `folder` when it is
/// fresh, else a new read within [`FETCH_TIMEOUT`], kept in `folder`.
/// `None` when neither works.
///
/// With a base URL `base`, that server answers first, with `key`. When it
/// has no such list, OpenRouter itself answers, and never gets `key`.
#[cfg(feature = "openai")]
pub async fn openrouter_list(
    folder: Option<&Path>,
    base: Option<&str>,
    key: Option<&str>,
) -> Option<HashMap<String, u64>> {
    list_from(folder, base, key, OPENROUTER_BASE_URL).await
}

/// [`openrouter_list`], with OpenRouter itself at `home`.
#[cfg(feature = "openai")]
async fn list_from(
    folder: Option<&Path>,
    base: Option<&str>,
    key: Option<&str>,
    home: &str,
) -> Option<HashMap<String, u64>> {
    let now_ms = jiff::Timestamp::now().as_millisecond();
    if let Some(windows) = folder.and_then(|folder| kept(folder, base, now_ms)) {
        return Some(windows);
    }
    // Two reads share the longest wait, so a base URL never makes a start
    // slower.
    let windows = match base {
        None => read(home, None, FETCH_TIMEOUT).await,
        Some(base) => match read(base, key, FETCH_TIMEOUT / 2).await {
            Ok(windows) => Ok(windows),
            Err(at_base) => {
                tracing::debug!(error = %at_base, "the base URL has no model list, so OpenRouter answers");
                read(home, None, FETCH_TIMEOUT / 2)
                    .await
                    .map_err(|at_home| format!("{at_home}; at the base URL: {at_base}"))
            }
        },
    };
    match windows {
        Ok(windows) => {
            if let Some(folder) = folder {
                keep(folder, base, &windows, now_ms);
            }
            Some(windows)
        }
        Err(error) => {
            tracing::warn!(%error, "the model list of OpenRouter did not load");
            None
        }
    }
}

/// The model list under `base`, within `wait`, or why there is none.
#[cfg(feature = "openai")]
async fn read(
    base: &str,
    key: Option<&str>,
    wait: Duration,
) -> Result<HashMap<String, u64>, String> {
    tokio::time::timeout(wait, fetch_openrouter(base, key))
        .await
        .map_err(|_| String::from("no answer in time"))?
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed() -> HashMap<String, u64> {
        HashMap::from([
            (String::from("qwen/qwen3-coder"), 262_144),
            (String::from("anthropic/claude-sonnet-4.5"), 1_000_000),
        ])
    }

    #[test]
    fn the_list_answers_before_the_table() {
        let listed = listed();
        let window = resolve(Some("anthropic/claude-sonnet-4.5"), Some(&listed));
        assert_eq!(
            window.map(|w| (w.tokens, w.source)),
            Some((1_000_000, Source::OpenRouter))
        );
        let coder = resolve(Some("qwen/qwen3-coder"), Some(&listed));
        assert_eq!(coder.map(|w| w.tokens), Some(262_144));
    }

    #[test]
    fn the_table_answers_with_no_list() {
        let window = resolve(Some("claude-opus-5-5"), None);
        assert_eq!(
            window.map(|w| (w.tokens, w.source)),
            Some((1_000_000, Source::Table))
        );
    }

    #[test]
    fn a_listed_gpt_5_window_is_the_input_that_it_takes() {
        let listed = HashMap::from([(String::from("openai/gpt-5"), 400_000)]);
        let window = resolve(Some("openai/gpt-5"), Some(&listed));
        assert_eq!(
            window.map(|w| (w.tokens, w.source)),
            Some((272_000, Source::OpenRouter))
        );
    }

    #[test]
    fn an_unknown_model_has_no_window() {
        assert_eq!(resolve(Some("some/new-model"), Some(&listed())), None);
        assert_eq!(resolve(None, Some(&listed())), None);
    }

    #[test]
    fn an_unknown_model_gets_the_default_window() {
        let window = resolve_or_default(Some("some/new-model"), Some(&listed()));
        assert_eq!(
            (window.tokens, window.source),
            (DEFAULT_WINDOW_TOKENS, Source::Default)
        );
        let known = resolve_or_default(Some("qwen/qwen3-coder"), Some(&listed()));
        assert_eq!(known.source, Source::OpenRouter);
    }

    #[cfg(feature = "openai")]
    #[test]
    fn a_kept_list_is_read_for_a_day() {
        let folder = tempfile::tempdir().unwrap();
        let windows = listed();
        keep(folder.path(), None, &windows, 1_000);
        assert_eq!(kept(folder.path(), None, 1_000), Some(windows.clone()));
        let day = i64::try_from(CACHE_FOR.as_millis()).unwrap();
        assert_eq!(kept(folder.path(), None, 1_000 + day - 1), Some(windows));
        assert_eq!(kept(folder.path(), None, 1_000 + day), None, "a day old");
        assert_eq!(
            kept(folder.path(), None, 999),
            None,
            "a clock that went back"
        );
    }

    #[cfg(feature = "openai")]
    #[test]
    fn a_missing_or_broken_list_is_not_kept() {
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(kept(folder.path(), None, 0), None);
        std::fs::write(folder.path().join(CACHE_FILE), "not json").unwrap();
        assert_eq!(kept(folder.path(), None, 0), None);
    }

    #[cfg(feature = "openai")]
    #[tokio::test]
    async fn a_fresh_kept_list_reads_no_network() {
        let folder = tempfile::tempdir().unwrap();
        let now_ms = jiff::Timestamp::now().as_millisecond();
        keep(folder.path(), None, &listed(), now_ms);
        assert_eq!(
            openrouter_list(Some(folder.path()), None, None).await,
            Some(listed())
        );
    }

    /// A server that gives each connection `status` and `body`, and the
    /// heads of the requests that it saw.
    #[cfg(feature = "openai")]
    async fn serve(
        status: u16,
        body: &'static str,
    ) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = std::sync::Arc::clone(&seen);
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    head.push(socket.read_u8().await.unwrap());
                }
                log.lock()
                    .unwrap()
                    .push(String::from_utf8(head).unwrap().to_lowercase());
                let answer = format!(
                    "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(answer.as_bytes()).await.unwrap();
            }
        });
        (base, seen)
    }

    #[cfg(feature = "openai")]
    const LIST: &str = r#"{"data":[{"id":"fake/fake","context_length":4096}]}"#;

    /// The base URL gets the read and the key, and OpenRouter gets
    /// nothing (issue #522).
    #[cfg(feature = "openai")]
    #[tokio::test]
    async fn the_base_url_gives_the_list() {
        let (base, at_base) = serve(200, LIST).await;
        let (home, at_home) = serve(200, LIST).await;
        let folder = tempfile::tempdir().unwrap();
        let list = || list_from(Some(folder.path()), Some(&base), Some("sk-1"), &home);
        assert_eq!(list().await.unwrap().get("fake/fake").copied(), Some(4_096));
        assert!(list().await.is_some(), "the kept list answers");
        let heads = at_base.lock().unwrap().clone();
        assert_eq!(heads.len(), 1);
        assert!(heads[0].starts_with("get /v1/models "), "{heads:?}");
        assert!(heads[0].contains("authorization: bearer sk-1"), "{heads:?}");
        assert!(at_home.lock().unwrap().is_empty());
    }

    /// The relay of zerg refuses the list, and another server may list its
    /// models with no window. OpenRouter then answers, with no key.
    #[cfg(feature = "openai")]
    #[tokio::test]
    async fn openrouter_answers_for_a_base_url_with_no_list() {
        for (status, body) in [(403, "no"), (200, r#"{"data":[{"id":"fake/fake"}]}"#)] {
            let (base, _) = serve(status, body).await;
            let (home, at_home) = serve(200, LIST).await;
            let listed = list_from(None, Some(&base), Some("sk-1"), &home).await;
            assert_eq!(listed.unwrap().get("fake/fake").copied(), Some(4_096));
            let heads = at_home.lock().unwrap().clone();
            assert!(!heads[0].contains("authorization"), "{heads:?}");
        }
        let (base, _) = serve(404, "").await;
        assert_eq!(list_from(None, Some(&base), None, &base).await, None);
    }

    #[cfg(feature = "openai")]
    #[test]
    fn a_kept_list_serves_its_own_base_url() {
        let folder = tempfile::tempdir().unwrap();
        keep(folder.path(), Some("http://u:secret@a/v1"), &listed(), 0);
        assert_eq!(
            kept(folder.path(), Some("http://u:secret@a/v1"), 1),
            Some(listed())
        );
        assert_eq!(kept(folder.path(), Some("http://b/v1"), 1), None);
        assert_eq!(kept(folder.path(), None, 1), None);
        let file = std::fs::read_to_string(folder.path().join(CACHE_FILE)).unwrap();
        assert!(!file.contains("secret"), "{file}");
        // The file of an older lg names no base URL: OpenRouter itself.
        std::fs::write(
            folder.path().join(CACHE_FILE),
            r#"{"read_ms":0,"windows":{"m":1}}"#,
        )
        .unwrap();
        assert!(kept(folder.path(), None, 1).is_some());
    }
}
