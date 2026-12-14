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
//!    restart reads no network.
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
/// `name`.
#[must_use]
pub fn resolve(name: Option<&str>, listed: Option<&HashMap<String, u64>>) -> Option<Window> {
    let name = name?;
    if let Some(tokens) = listed.and_then(|listed| window_in(listed, name)) {
        return Some(Window {
            tokens,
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
    /// The window of each model, by its id.
    windows: HashMap<String, u64>,
}

#[cfg(feature = "openai")]
/// The kept list in `folder`, when it is younger than [`CACHE_FOR`] at
/// `now_ms`.
fn kept(folder: &Path, now_ms: i64) -> Option<HashMap<String, u64>> {
    let text = std::fs::read_to_string(folder.join(CACHE_FILE)).ok()?;
    let kept: Kept = serde_json::from_str(&text).ok()?;
    let age = now_ms.checked_sub(kept.read_ms)?;
    let fresh = i64::try_from(CACHE_FOR.as_millis()).unwrap_or(i64::MAX);
    (0..fresh).contains(&age).then_some(kept.windows)
}

#[cfg(feature = "openai")]
/// Keeps `windows`, read at `now_ms`, in `folder`. A failed write only
/// costs a read at the next start.
fn keep(folder: &Path, windows: &HashMap<String, u64>, now_ms: i64) {
    let kept = Kept {
        read_ms: now_ms,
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
#[cfg(feature = "openai")]
pub async fn openrouter_list(folder: Option<&Path>) -> Option<HashMap<String, u64>> {
    let now_ms = jiff::Timestamp::now().as_millisecond();
    if let Some(windows) = folder.and_then(|folder| kept(folder, now_ms)) {
        return Some(windows);
    }
    let read =
        tokio::time::timeout(FETCH_TIMEOUT, littleguy_models::windows::fetch_openrouter()).await;
    match read {
        Ok(Ok(windows)) => {
            if let Some(folder) = folder {
                keep(folder, &windows, now_ms);
            }
            Some(windows)
        }
        Ok(Err(error)) => {
            tracing::warn!(%error, "the model list of OpenRouter did not load");
            None
        }
        Err(_) => {
            tracing::warn!("the model list of OpenRouter did not load in time");
            None
        }
    }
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
            Some((200_000, Source::Table))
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
        keep(folder.path(), &windows, 1_000);
        assert_eq!(kept(folder.path(), 1_000), Some(windows.clone()));
        let day = i64::try_from(CACHE_FOR.as_millis()).unwrap();
        assert_eq!(kept(folder.path(), 1_000 + day - 1), Some(windows));
        assert_eq!(kept(folder.path(), 1_000 + day), None, "a day old");
        assert_eq!(kept(folder.path(), 999), None, "a clock that went back");
    }

    #[cfg(feature = "openai")]
    #[test]
    fn a_missing_or_broken_list_is_not_kept() {
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(kept(folder.path(), 0), None);
        std::fs::write(folder.path().join(CACHE_FILE), "not json").unwrap();
        assert_eq!(kept(folder.path(), 0), None);
    }

    #[cfg(feature = "openai")]
    #[tokio::test]
    async fn a_fresh_kept_list_reads_no_network() {
        let folder = tempfile::tempdir().unwrap();
        let now_ms = jiff::Timestamp::now().as_millisecond();
        keep(folder.path(), &listed(), now_ms);
        assert_eq!(openrouter_list(Some(folder.path())).await, Some(listed()));
    }
}
