//! The `[chat_relay]` section: Discord and Slack through zerg (ADR
//! `chat-through-zerg`).
//!
//! zerg holds the one Slack app and the one Discord bot of a fleet. It
//! calls the relay hooks of `lg serve` with each message, and lg sends each
//! reply to `<url>/send`. So the section needs the owner hook.

use schemars::JsonSchema;
use serde::Deserialize;

use super::{ConfigError, HooksConfig, RawHooks, hooks, is_variable};

/// The `[chat_relay]` section as the file holds it.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct RawChatRelay {
    /// The base URL of the chat relay, such as
    /// `https://zerg.example/chat/v1`. A reply goes to `<url>/send`. It is
    /// https, or http on a loopback host.
    url: String,
    /// The variable that holds the bearer token of the relay.
    bearer_env: String,
}

/// Discord and Slack through the chat relay of zerg.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatRelayConfig {
    /// The base URL of the relay, with no trailing `/`.
    pub url: String,
    /// The variable that holds the bearer token of the relay.
    pub bearer_env: String,
}

/// Whether `url` is an https URL, or an http URL on a loopback host. Each
/// has a host, and no user, query or fragment.
pub(super) fn service_url(url: &str) -> bool {
    let (rest, plain_http) = match (url.strip_prefix("https://"), url.strip_prefix("http://")) {
        (Some(rest), _) => (rest, false),
        (None, Some(rest)) => (rest, true),
        (None, None) => return false,
    };
    let host = rest.split('/').next().unwrap_or_default();
    let clean = !host.is_empty()
        && !rest.contains(['@', '?', '#', '"', '\'', '\\'])
        && !rest.chars().any(char::is_whitespace);
    let loopback = || {
        let name = host
            .rsplit_once(':')
            .filter(|(_, port)| port.chars().all(|c| c.is_ascii_digit()))
            .map_or(host, |(name, _)| name);
        name == "localhost" || name == "127.0.0.1" || name == "[::1]"
    };
    clean && (!plain_http || loopback())
}

/// Checks the `[hooks]` section, then the `[chat_relay]` section against
/// it.
///
/// # Errors
///
/// Returns the error of either section.
pub(super) fn with_hooks(
    raw_hooks: Option<RawHooks>,
    raw: Option<RawChatRelay>,
) -> Result<(Option<HooksConfig>, Option<ChatRelayConfig>), ConfigError> {
    let hooks = raw_hooks.map(hooks).transpose()?;
    let relay = raw.map(|raw| chat_relay(raw, hooks.as_ref())).transpose()?;
    Ok((hooks, relay))
}

/// Checks the `[chat_relay]` section against the `hooks` of the config.
///
/// # Errors
///
/// Returns [`ConfigError::ChatRelay`] when the URL is not an https URL,
/// the variable name is not valid, or the config has no owner hook.
pub(super) fn chat_relay(
    raw: RawChatRelay,
    hooks: Option<&HooksConfig>,
) -> Result<ChatRelayConfig, ConfigError> {
    if !service_url(&raw.url) {
        return Err(ConfigError::ChatRelay(format!(
            "url `{}` is not an https URL, or an http URL on a loopback host",
            raw.url
        )));
    }
    if !is_variable(&raw.bearer_env) {
        return Err(ConfigError::ChatRelay(format!(
            "bearer_env `{}` is not an environment variable name",
            raw.bearer_env
        )));
    }
    if hooks
        .and_then(|hooks| hooks.owner_token_env.as_ref())
        .is_none()
    {
        return Err(ConfigError::ChatRelay(String::from(
            "it needs [hooks] with owner_token_env, because zerg calls the relay hooks",
        )));
    }
    Ok(ChatRelayConfig {
        url: raw.url.trim_end_matches('/').to_owned(),
        bearer_env: raw.bearer_env,
    })
}

#[cfg(test)]
mod tests {
    use super::super::Config;
    use super::*;

    const HOOKS: &str = "[hooks]\nowner_token_env = \"LG_OWNER_TOKEN\"\n";

    fn parse(section: &str) -> Result<Config, ConfigError> {
        Config::parse(&format!("owner = \"m\"\n{HOOKS}{section}"))
    }

    #[test]
    fn the_section_is_read() {
        assert_eq!(parse("").unwrap().chat_relay, None);
        let config = parse(
            "[chat_relay]\nurl = \"https://zerg.example/chat/v1/\"\nbearer_env = \"ZERG_MCP_TOKEN\"\n",
        )
        .unwrap();
        assert_eq!(
            config.chat_relay,
            Some(ChatRelayConfig {
                url: String::from("https://zerg.example/chat/v1"),
                bearer_env: String::from("ZERG_MCP_TOKEN"),
            })
        );
    }

    #[test]
    fn plain_http_serves_only_on_loopback() {
        for good in [
            "http://127.0.0.1:9/chat/v1",
            "http://localhost/chat",
            "http://[::1]:80/x",
            "https://zerg.fly.dev",
        ] {
            assert!(service_url(good), "{good}");
        }
        for bad in [
            "http://zerg.example/chat",
            "http://127.0.0.1.evil.example/x",
            "https://",
            "https://user@zerg.example",
            "https://zerg.example/?q=1",
            "ftp://zerg.example",
            "zerg.example",
        ] {
            assert!(!service_url(bad), "{bad}");
        }
    }

    #[test]
    fn a_bad_section_says_why() {
        let bad = |section: &str| parse(section).unwrap_err().to_string();
        assert!(
            bad("[chat_relay]\nurl = \"http://zerg.example\"\nbearer_env = \"T\"\n")
                .contains("not an https URL")
        );
        assert!(
            bad("[chat_relay]\nurl = \"https://zerg.example\"\nbearer_env = \"a b\"\n")
                .contains("not an environment variable name")
        );
        assert!(bad("[chat_relay]\nurl = \"https://zerg.example\"\n").contains("bearer_env"));
        let no_hooks = Config::parse(
            "owner = \"m\"\n[chat_relay]\nurl = \"https://zerg.example\"\nbearer_env = \"T\"\n",
        )
        .unwrap_err()
        .to_string();
        assert!(no_hooks.contains("owner_token_env"), "{no_hooks}");
    }
}
