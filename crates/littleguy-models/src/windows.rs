//! The context window of a model, and the refusal of a request over it
//! (ADR `the-window-of-the-model-bounds-the-op`).
//!
//! A model refuses a request that is longer than its window. That refusal
//! lost the work of the op as a plain provider error. arXiv 2609.20804
//! measures that most of the gain of context management is a run that did
//! not die of it. So the refusal gets an error of its own, with the stable
//! code [`WINDOW_FULL`] at the start of its message, and the request cap
//! follows the window, so that the reset comes first.
//!
//! The window comes from the config, the model list of OpenRouter or the
//! table of `littleguy_core::memory_room::window_tokens`.

use std::collections::HashMap;

use autumn_harvest_agent::{AgentError, ErrorKind};

/// The code at the start of the message of a length refusal. The answer
/// to the owner, the run log and the trajectory carry it.
pub const WINDOW_FULL: &str = "window_full";

/// The URL of the model list under the base URL `base`.
#[must_use]
pub fn models_url(base: &str) -> String {
    format!("{}/models", base.trim_end_matches('/'))
}

/// The most models that a list may hold. The list of OpenRouter holds a
/// few hundred, so this bound only stops a broken answer.
pub const MAX_LISTED_MODELS: usize = 20_000;

/// The words of a length refusal, in lower case. Anthropic says "prompt
/// is too long". OpenAI says `context_length_exceeded`. OpenRouter says
/// "maximum context length".
const TOO_LONG: [&str; 6] = [
    "context_length_exceeded",
    "maximum context length",
    "prompt is too long",
    "context window",
    "input is too long",
    "too many input tokens",
];

/// Whether a refusal with `status` and `body` says that the request was
/// longer than the window of the model. A 413 always says so.
#[must_use]
pub fn too_long(status: u16, body: &str) -> bool {
    if status == 413 {
        return true;
    }
    if status != 400 {
        return false;
    }
    let body = body.to_lowercase();
    TOO_LONG.iter().any(|words| body.contains(words))
}

/// The error of a refused request with `status`, `body` and the error
/// kind `kind` of a plain refusal.
///
/// A length refusal is [`ErrorKind::Budget`], with [`WINDOW_FULL`] first,
/// so the owner reads why the op stopped. The body holds no secret: each
/// key is a header. Only its first 500 characters stay.
#[must_use]
pub fn refusal(status: u16, body: &str, kind: ErrorKind) -> AgentError {
    let detail: String = body.chars().take(500).collect();
    if too_long(status, body) {
        AgentError::new(
            ErrorKind::Budget,
            format!(
                "{WINDOW_FULL}: the request is longer than the window of the model \
                 (HTTP {status}: {detail})"
            ),
        )
    } else {
        AgentError::new(kind, format!("HTTP {status}: {detail}"))
    }
}

/// The window of each model in a model list of OpenRouter, by its id.
///
/// The list is `{"data": [{"id": ..., "context_length": ...}]}`. An entry
/// with no id, no window or a window of 0 is skipped. A canonical slug is
/// kept too, so a name of either form finds its window.
///
/// # Errors
///
/// Returns an error when the text is not such a list, or holds more than
/// [`MAX_LISTED_MODELS`] entries.
pub fn parse_openrouter(text: &str) -> Result<HashMap<String, u64>, AgentError> {
    let decode = |why: String| AgentError::new(ErrorKind::Decode, why);
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|e| decode(format!("the model list: {e}")))?;
    let data = value
        .get("data")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| decode(String::from("the model list has no data")))?;
    if data.len() > MAX_LISTED_MODELS {
        return Err(decode(format!(
            "the model list holds {} models, over {MAX_LISTED_MODELS}",
            data.len()
        )));
    }
    let mut windows = HashMap::new();
    for entry in data {
        let Some(tokens) = entry
            .get("context_length")
            .and_then(serde_json::Value::as_u64)
            .filter(|tokens| *tokens > 0)
        else {
            continue;
        };
        for key in ["id", "canonical_slug"] {
            if let Some(id) = entry.get(key).and_then(serde_json::Value::as_str) {
                windows.insert(id.to_owned(), tokens);
            }
        }
    }
    Ok(windows)
}

/// The window of `name` in `windows`.
///
/// A `~` alias of OpenRouter names a model with no `~`, so a name not in
/// the list is also read without it.
/// A routing variant such as `:nitro` works on each model, and no list
/// holds it. So such a name is read without its suffix last.
#[must_use]
pub fn window_in<S: std::hash::BuildHasher>(
    windows: &HashMap<String, u64, S>,
    name: &str,
) -> Option<u64> {
    let plain = name.trim_start_matches('~');
    let model = plain.rsplit_once(':').map_or(plain, |(model, _)| model);
    [name, plain, model]
        .into_iter()
        .find_map(|name| windows.get(name).copied())
}

/// Reads the model list in the form of OpenRouter under the base URL
/// `base`. The list of OpenRouter itself needs no `key`. A proxy may.
///
/// # Errors
///
/// Returns an error when the request fails, or the answer is not a list
/// or names no window. Another server may list its models with no window,
/// and such a list helps no one.
#[cfg(feature = "openai")]
pub async fn fetch_openrouter(
    base: &str,
    key: Option<&str>,
) -> Result<HashMap<String, u64>, AgentError> {
    let mut call = crate::http::client()?.get(models_url(base));
    if let Some(key) = key {
        call = call.bearer_auth(key);
    }
    // A base URL may hold a secret, so the error leaves the URL out.
    let response = call.send().await.map_err(|e| {
        AgentError::new(
            ErrorKind::Transport,
            format!("the model list: {}", e.without_url()),
        )
    })?;
    let status = response.status().as_u16();
    let text = crate::http::read_body(response).await?;
    if !(200..300).contains(&status) {
        return Err(refusal(status, &text, crate::http::error_kind(status)));
    }
    let windows = parse_openrouter(&text)?;
    if windows.is_empty() {
        return Err(AgentError::new(
            ErrorKind::Decode,
            "the model list names no window",
        ));
    }
    Ok(windows)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn each_provider_says_too_long_in_its_own_words() {
        for body in [
            r#"{"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 210000 tokens > 200000 maximum"}}"#,
            r#"{"error":{"code":"context_length_exceeded","message":"This model's maximum context length is 128000 tokens."}}"#,
            r#"{"error":{"message":"This endpoint's maximum context length is 131072 tokens. However, you requested about 140000 tokens","code":400}}"#,
        ] {
            assert!(too_long(400, body), "{body}");
        }
        assert!(too_long(413, ""), "a 413 is always too long");
    }

    #[test]
    fn another_refusal_is_not_too_long() {
        assert!(!too_long(
            400,
            r#"{"error":{"message":"invalid tool schema"}}"#
        ));
        assert!(!too_long(429, "maximum context length"), "a rate limit");
        assert!(!too_long(500, "prompt is too long"), "a server fault");
    }

    #[test]
    fn a_length_refusal_is_a_budget_error_named_window_full() {
        let error = refusal(400, "prompt is too long", ErrorKind::Provider);
        assert_eq!(error.kind(), ErrorKind::Budget);
        assert!(error.to_string().contains(WINDOW_FULL), "{error}");
        assert!(!error.kind().is_retryable(), "the same request fails again");
        let plain = refusal(400, "bad schema", ErrorKind::Provider);
        assert_eq!(plain.kind(), ErrorKind::Provider);
        assert!(
            plain.to_string().contains("HTTP 400: bad schema"),
            "{plain}"
        );
    }

    #[test]
    fn a_refusal_keeps_500_characters_of_the_body() {
        let body = "x".repeat(2_000);
        let error = refusal(400, &body, ErrorKind::Provider);
        assert!(error.to_string().len() < 600, "{}", error.to_string().len());
    }

    #[test]
    fn the_openrouter_list_gives_each_window() {
        let text = r#"{"data":[
            {"id":"anthropic/claude-sonnet-4.5","canonical_slug":"anthropic/claude-4.5-sonnet-20250929","context_length":1000000},
            {"id":"qwen/qwen3-coder","context_length":262144},
            {"id":"broken/no-window"},
            {"id":"broken/zero","context_length":0},
            {"context_length":4096}
        ]}"#;
        let windows = parse_openrouter(text).unwrap();
        assert_eq!(window_in(&windows, "qwen/qwen3-coder"), Some(262_144));
        assert_eq!(
            window_in(&windows, "anthropic/claude-4.5-sonnet-20250929"),
            Some(1_000_000)
        );
        assert_eq!(window_in(&windows, "broken/no-window"), None);
        assert_eq!(window_in(&windows, "broken/zero"), None);
        assert_eq!(windows.len(), 3);
    }

    #[test]
    fn a_tilde_alias_reads_the_model_it_names() {
        let windows = HashMap::from([(String::from("anthropic/claude-sonnet-latest"), 200_000)]);
        assert_eq!(
            window_in(&windows, "~anthropic/claude-sonnet-latest"),
            Some(200_000)
        );
        assert_eq!(window_in(&windows, "~other/model"), None);
    }

    /// `OpenRouter` takes `:nitro`, `:floor` and `:exacto` on each model, and
    /// lists none of them. Such a name has the window of its model.
    #[test]
    fn a_routing_variant_reads_the_model_it_routes() {
        let windows = HashMap::from([
            (String::from("vendor/small"), 128_000),
            (String::from("vendor/small:free"), 32_000),
        ]);
        for name in [
            "vendor/small:nitro",
            "vendor/small:floor",
            "~vendor/small:exacto",
        ] {
            assert_eq!(window_in(&windows, name), Some(128_000), "{name}");
        }
        assert_eq!(window_in(&windows, "vendor/small:free"), Some(32_000));
        assert_eq!(window_in(&windows, "other/model:nitro"), None);
    }

    #[test]
    fn the_list_is_under_the_base_url() {
        assert_eq!(models_url("http://h:1/v1/"), "http://h:1/v1/models");
        assert_eq!(models_url("http://h:1/v1"), "http://h:1/v1/models");
    }

    #[test]
    fn a_broken_list_is_an_error() {
        assert!(parse_openrouter("not json").is_err());
        assert!(parse_openrouter(r#"{"models":[]}"#).is_err());
        assert_eq!(parse_openrouter(r#"{"data":[]}"#).unwrap().len(), 0);
    }

    proptest! {
        #[test]
        fn any_text_parses_or_fails_without_a_panic(text in ".{0,200}") {
            let _ = parse_openrouter(&text);
        }

        #[test]
        fn only_a_400_or_a_413_is_too_long(status in 100_u16..600, body in ".{0,80}") {
            if too_long(status, &body) {
                prop_assert!(status == 400 || status == 413);
            }
        }
    }
}
