//! The `[user]` section: what the owner wrote about themselves (ADR 0066).
//!
//! Other harnesses keep this text in a `USER.md` file. Here it is a key of
//! `lg.toml`, so zerg can send one profile to each agent of an owner in the
//! config that it already sends. The owner writes it. The assistant only
//! reads it. What the assistant learns about the owner goes into its own
//! `user` memory block, which is a different thing.

use schemars::JsonSchema;
use serde::Deserialize;

use super::ConfigError;

/// The most characters of `[user] about`.
///
/// The text goes into every model call, so it costs about a token for each
/// four characters. `OpenClaw` gives its `USER.md` the same budget.
pub const MAX_ABOUT_CHARS: usize = 4000;

/// The `[user]` section as the file holds it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct RawUser {
    /// What the owner wrote about themselves: who they are, how they work
    /// and what they want from the assistant. Each model call of the
    /// assistant starts with it. At most 4000 characters. An empty text sets
    /// no profile.
    #[schemars(extend("maxLength" = MAX_ABOUT_CHARS))]
    about: Option<String>,
}

/// What the owner wrote about themselves (ADR 0066).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserConfig {
    /// The profile text, trimmed. `None` when the config sets none, or an
    /// empty text.
    pub about: Option<String>,
}

/// Checks the `[user]` section.
///
/// # Errors
///
/// Returns [`ConfigError::UserAbout`] when the text is over
/// [`MAX_ABOUT_CHARS`].
pub(super) fn user(raw: Option<RawUser>) -> Result<UserConfig, ConfigError> {
    let about = raw
        .and_then(|raw| raw.about)
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty());
    if let Some(text) = &about {
        let chars = text.chars().count();
        if chars > MAX_ABOUT_CHARS {
            return Err(ConfigError::UserAbout(chars));
        }
    }
    Ok(UserConfig { about })
}

#[cfg(test)]
mod tests {
    use crate::Config;

    use super::*;

    fn parse(text: &str) -> Result<Config, ConfigError> {
        Config::parse(&format!("owner = \"mark\"\n{text}"))
    }

    #[test]
    fn the_profile_is_read_and_trimmed() {
        let config = parse("[user]\nabout = \"\"\"\nI am Mark. I write Rust.\n\"\"\"").unwrap();
        assert_eq!(
            config.user.about.as_deref(),
            Some("I am Mark. I write Rust.")
        );
    }

    #[test]
    fn no_section_and_an_empty_text_set_no_profile() {
        assert_eq!(parse("").unwrap().user, UserConfig::default());
        assert_eq!(parse("[user]").unwrap().user, UserConfig::default());
        assert_eq!(
            parse("[user]\nabout = \"  \\n \"").unwrap().user,
            UserConfig::default()
        );
    }

    #[test]
    fn a_profile_over_the_cap_is_refused() {
        let at_cap = "é".repeat(MAX_ABOUT_CHARS);
        let config = parse(&format!("[user]\nabout = \"{at_cap}\"")).unwrap();
        assert_eq!(
            config.user.about.map(|a| a.chars().count()),
            Some(MAX_ABOUT_CHARS)
        );
        let over = "a".repeat(MAX_ABOUT_CHARS + 1);
        let error = parse(&format!("[user]\nabout = \"{over}\"")).unwrap_err();
        assert!(matches!(error, ConfigError::UserAbout(n) if n == MAX_ABOUT_CHARS + 1));
        assert!(error.to_string().contains("4000"), "{error}");
    }

    #[test]
    fn an_unknown_key_is_refused() {
        assert!(parse("[user]\nname = \"Mark\"").is_err());
    }
}
