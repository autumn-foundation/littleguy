//! Sticky routing to a warm cache (ADR `requests-stick-to-a-warm-cache`).
//!
//! A provider keeps a prompt cache on the machines that served a prefix.
//! A request that lands on another machine misses it and pays for the
//! whole prompt again. OpenRouter sends a request with a `session_id` to
//! the provider that served the last request with that id. OpenAI routes
//! the requests that share a `prompt_cache_key` to the same cache.
//!
//! [`cache_key`] names a request by its model and its Tier 0: the leading
//! system text before the memory snapshot. So a chat and a tick share one
//! key, and a memory edit or a new message keeps it. The key holds a short
//! hash and no prompt text, so a provider log shows nothing of the prompt.

use std::fmt::Write as _;

use autumn_harvest_agent::{ChatRequest, ChatRole};
use sha2::{Digest, Sha256};

use super::{OPENAI_BASE_URL, Provider, text_of};
use crate::prefix::split_snapshot;

/// The head of each key, so a provider log shows where it came from.
const KEY_HEAD: &str = "lg-";

/// The bytes of the hash in a key. Eight bytes are sixteen hex digits.
const KEY_BYTES: usize = 8;

/// The key that routes `request` for `model` to a warm cache, or `None`
/// when the request has no Tier 0.
///
/// The key is `lg-` and the first sixteen hex digits of the SHA-256 of
/// the model, a NUL byte and Tier 0. Tier 0 is the text of the leading
/// system messages before the memory snapshot, as the prefix mark of
/// [`super::request_body`] cuts it. A memory edit and a new message keep
/// the key. A new model, profile, system text or skill listing changes it,
/// and so does the cache that it routes to.
#[must_use]
pub fn cache_key(model: &str, request: &ChatRequest) -> Option<String> {
    let texts: Vec<String> = request
        .messages
        .iter()
        .take_while(|message| message.role == ChatRole::System)
        .map(|message| text_of(&message.content))
        .collect();
    let text = texts.join("\n\n");
    let (tier0, _) = split_snapshot(&text);
    if tier0.trim().is_empty() {
        return None;
    }
    let mut hash = Sha256::new();
    hash.update(model.as_bytes());
    hash.update([0]);
    hash.update(tier0.as_bytes());
    let digest = hash.finalize();
    Some(
        digest
            .iter()
            .take(KEY_BYTES)
            .fold(String::from(KEY_HEAD), |mut key, byte| {
                let _ = write!(key, "{byte:02x}");
                key
            }),
    )
}

/// The body field that carries the [`cache_key`] for `provider` at
/// `base_url`, or `None` when the server may not take one.
///
/// OpenRouter takes `session_id`. OpenAI takes `prompt_cache_key`, but a
/// server that copies the API may refuse a field it does not know. So only
/// the URL of OpenAI gets it.
#[must_use]
pub fn route_field(provider: Provider, base_url: &str) -> Option<&'static str> {
    match provider {
        Provider::OpenRouter => Some("session_id"),
        Provider::OpenAi => {
            (base_url.trim_end_matches('/') == OPENAI_BASE_URL).then_some("prompt_cache_key")
        }
    }
}

#[cfg(test)]
mod tests {
    use autumn_harvest_agent::{ChatMessage, ChatRole};
    use serde_json::Value;

    use super::super::{OpenAiModel, streaming_body};
    use super::*;

    /// A request with the system texts `system`, then the user texts
    /// `users`.
    fn request(system: &[&str], users: &[&str]) -> ChatRequest {
        let messages = system
            .iter()
            .map(|text| ChatMessage::text(ChatRole::System, *text))
            .chain(
                users
                    .iter()
                    .map(|text| ChatMessage::text(ChatRole::User, *text)),
            )
            .collect();
        ChatRequest {
            messages,
            tools: Vec::new(),
            max_tokens: None,
            temperature: None,
            draw: None,
        }
    }

    /// A request with the owner profile, the system text `tier0` and the
    /// snapshot `notes`, then the user texts `users`.
    fn chat(tier0: &str, notes: &str, users: &[&str]) -> ChatRequest {
        let prompt = format!("{tier0}\n\n## Memory\nYour own notes, as they were.\n{notes}");
        request(&["Owner: Mark.", &prompt], users)
    }

    #[test]
    fn the_same_tier_0_and_model_keep_one_key() {
        let first = chat("You are littleguy.", "tea", &["hi"]);
        let later = chat(
            "You are littleguy.",
            "coffee, and a new note",
            &["hi", "what now?"],
        );
        let key = cache_key("vendor/model", &first);
        assert!(key.is_some());
        assert_eq!(
            key,
            cache_key("vendor/model", &later),
            "a memory edit and a new message keep the key"
        );
    }

    #[test]
    fn a_new_tier_0_or_model_gives_a_new_key() {
        let base = cache_key("vendor/model", &chat("You are littleguy.", "tea", &["hi"]));
        let tier0 = cache_key("vendor/model", &chat("You are bigguy.", "tea", &["hi"]));
        let model = cache_key("vendor/other", &chat("You are littleguy.", "tea", &["hi"]));
        let profile = cache_key(
            "vendor/model",
            &request(&["Owner: Ada.", "You are littleguy."], &["hi"]),
        );
        assert!(base.is_some() && tier0.is_some() && model.is_some() && profile.is_some());
        assert_ne!(base, tier0);
        assert_ne!(base, model);
        assert_ne!(base, profile);
        // The separator keeps the model and the text apart.
        assert_ne!(
            cache_key("ab", &request(&["c"], &[])),
            cache_key("a", &request(&["bc"], &[]))
        );
    }

    #[test]
    fn a_key_is_a_short_hash_with_no_prompt_text() {
        let Some(key) = cache_key("vendor/model", &chat("You are littleguy.", "tea", &["hi"]))
        else {
            panic!("a request with Tier 0 has a key");
        };
        let hash = key.strip_prefix("lg-").unwrap_or_default();
        assert_eq!(hash.len(), 16, "{key}");
        assert!(
            hash.chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)),
            "{key}"
        );
        for text in ["littleguy", "Mark", "tea", "vendor"] {
            assert!(!key.contains(text), "{key}");
        }
    }

    #[test]
    fn a_request_with_no_tier_0_has_no_key() {
        assert_eq!(cache_key("m", &request(&[], &["hi"])), None);
        assert_eq!(cache_key("m", &request(&[""], &["hi"])), None);
        assert_eq!(
            cache_key("m", &request(&["## Memory\nYour own notes: tea"], &["hi"])),
            None,
            "a prompt that is all snapshot has no Tier 0"
        );
        // A system message after the first user message is not Tier 0.
        let mut late = request(&[], &["hi"]);
        late.messages
            .push(ChatMessage::text(ChatRole::System, "a later note"));
        assert_eq!(cache_key("m", &late), None);
    }

    /// The field `name` of `body`, as text.
    fn field<'a>(body: &'a Value, name: &str) -> Option<&'a str> {
        body.get(name).and_then(Value::as_str)
    }

    #[test]
    fn openai_takes_a_cache_key_only_at_its_own_url() {
        let ask = chat("You are littleguy.", "tea", &["hi"]);
        let key = cache_key("gpt-test", &ask);
        assert!(key.is_some());
        for url in ["https://api.openai.com/v1", "https://api.openai.com/v1/"] {
            let model = OpenAiModel::new(Provider::OpenAi, "k", "gpt-test").base_url(url);
            let body = model.live_body(&ask);
            assert_eq!(field(&body, "prompt_cache_key"), key.as_deref(), "{url}");
            assert!(body.get("session_id").is_none(), "{url}");
        }
        let default = OpenAiModel::new(Provider::OpenAi, "k", "gpt-test");
        assert_eq!(
            field(&default.live_body(&ask), "prompt_cache_key"),
            key.as_deref()
        );
        // A server that copies the API may refuse a field it does not know.
        let local = OpenAiModel::new(Provider::OpenAi, "k", "gpt-test")
            .base_url("http://localhost:8080/v1");
        let body = local.live_body(&ask);
        assert!(body.get("prompt_cache_key").is_none());
        assert!(body.get("session_id").is_none());
    }

    #[test]
    fn openrouter_takes_a_session_id() {
        let ask = chat("You are littleguy.", "tea", &["hi"]);
        let model = OpenAiModel::new(Provider::OpenRouter, "k", "vendor/model:batch");
        let body = model.live_body(&ask);
        assert!(body.get("session_id").is_some());
        assert_eq!(
            field(&body, "session_id"),
            cache_key("vendor/model", &ask).as_deref(),
            "the key names the model that the request names"
        );
        assert!(body.get("prompt_cache_key").is_none());
        let bare = model.live_body(&request(&[], &["hi"]));
        assert!(bare.get("session_id").is_none(), "no Tier 0, no key");
    }

    #[test]
    fn a_batch_body_carries_no_key() {
        let ask = chat("You are littleguy.", "tea", &["hi"]);
        for model in [
            OpenAiModel::new(Provider::OpenRouter, "k", "vendor/model"),
            OpenAiModel::new(Provider::OpenAi, "k", "gpt-test"),
        ] {
            let body = model.body(&ask);
            assert!(body.get("session_id").is_none());
            assert!(body.get("prompt_cache_key").is_none());
        }
    }

    #[test]
    fn a_stream_carries_the_key_of_a_plain_request() {
        let ask = chat("You are littleguy.", "tea", &["hi"]);
        for (model, name) in [
            (
                OpenAiModel::new(Provider::OpenRouter, "k", "vendor/model"),
                "session_id",
            ),
            (
                OpenAiModel::new(Provider::OpenAi, "k", "gpt-test"),
                "prompt_cache_key",
            ),
        ] {
            let plain = model.live_body(&ask);
            assert!(plain.get(name).is_some(), "{name}");
            let stream = model.stream_body(&ask);
            assert_eq!(stream["stream"], true);
            for name in ["session_id", "prompt_cache_key"] {
                assert_eq!(field(&stream, name), field(&plain, name), "{name}");
            }
            assert_eq!(stream, streaming_body(plain));
        }
    }

    #[test]
    fn the_routes_of_each_provider() {
        assert_eq!(
            route_field(Provider::OpenRouter, "https://openrouter.ai/api/v1"),
            Some("session_id")
        );
        assert_eq!(
            route_field(Provider::OpenAi, "https://api.openai.com/v1"),
            Some("prompt_cache_key")
        );
        assert_eq!(route_field(Provider::OpenAi, "http://127.0.0.1:1/v1"), None);
        assert_eq!(
            route_field(Provider::OpenAi, "https://api.openai.com.example/v1"),
            None
        );
    }
}
