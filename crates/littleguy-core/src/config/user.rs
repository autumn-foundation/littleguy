//! The `[user]` section: what the owner wrote about themselves (ADR 0066).
//!
//! Other harnesses keep this text in a `USER.md` file. Here it is a key of
//! `lg.toml`, so zerg can send one profile to each agent of an owner in the
//! config that it already sends. The owner writes it. The assistant only
//! reads it. What the assistant learns about the owner goes into its own
//! `user` memory block, which is a different thing.
//!
//! `agents_md` is the second text of the owner: the standing instructions
//! for every agent of the owner, as an `AGENTS.md` (ADR
//! `the-agents-md-of-the-owner`). zerg sends the same text to each agent.

use schemars::JsonSchema;
use serde::Deserialize;

use super::ConfigError;

/// The most characters of `[user] about`.
///
/// The text goes into every model call, so it costs tokens. Four characters
/// to a token is an English figure: measured on `cl100k_base`, Simplified
/// Chinese is 0.99 characters to a token and Traditional 0.78, so this
/// count is a larger budget in Chinese than in English. `OpenClaw` gives
/// its `USER.md` the same 4,000-character budget.
pub const MAX_ABOUT_CHARS: usize = 4000;

/// The most characters of `[user] agents_md`.
///
/// The text goes into every model call too, so a long one costs tokens on
/// every call. No study prices that cost as a function of size:
/// Gloaguen et al., "Evaluating AGENTS.md" (arXiv:2602.11988), binned
/// success by context-file length and found "no correlation". Anthropic's
/// guidance for the same kind of file is a line count -- "target under 200
/// lines per CLAUDE.md file. Longer files consume more context and reduce
/// adherence." This bound is therefore a judgement, chosen to sit near
/// that advice for ordinary prose, and not a measured threshold.
pub const MAX_AGENTS_MD_CHARS: usize = 8000;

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
    /// The standing instructions of the owner for every agent, as an
    /// `AGENTS.md`: the rules and the habits that each agent of the owner
    /// keeps. Each model call of the assistant starts with it, before the
    /// profile. At most 8000 characters, a judgement rather than a measured
    /// threshold. An empty text sets none.
    #[schemars(extend("maxLength" = MAX_AGENTS_MD_CHARS))]
    agents_md: Option<String>,
}

/// What the owner wrote about themselves (ADR 0066).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserConfig {
    /// The profile text, trimmed. `None` when the config sets none, or an
    /// empty text.
    pub about: Option<String>,
    /// The standing instructions for every agent, trimmed (ADR
    /// `the-agents-md-of-the-owner`). `None` when the config sets none, or
    /// an empty text.
    pub agents_md: Option<String>,
}

/// A trimmed text, or `None` when it is empty.
fn text(raw: Option<String>) -> Option<String> {
    raw.map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
}

/// The count of characters of `text`, when it is over `cap`.
fn over(text: Option<&String>, cap: usize) -> Option<usize> {
    text.map(|text| text.chars().count())
        .filter(|chars| *chars > cap)
}

/// Checks the `[user]` section.
///
/// # Errors
///
/// Returns [`ConfigError::UserAbout`] when the profile is over
/// [`MAX_ABOUT_CHARS`], and [`ConfigError::UserAgentsMd`] when the
/// instructions are over [`MAX_AGENTS_MD_CHARS`].
pub(super) fn user(raw: Option<RawUser>) -> Result<UserConfig, ConfigError> {
    let raw = raw.unwrap_or_default();
    let about = text(raw.about);
    if let Some(chars) = over(about.as_ref(), MAX_ABOUT_CHARS) {
        return Err(ConfigError::UserAbout(chars));
    }
    let agents_md = text(raw.agents_md);
    if let Some(chars) = over(agents_md.as_ref(), MAX_AGENTS_MD_CHARS) {
        return Err(ConfigError::UserAgentsMd(chars));
    }
    Ok(UserConfig { about, agents_md })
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
    fn the_agents_md_is_read_trimmed_and_capped() {
        let config = parse("[user]\nagents_md = \"\"\"\n# Rules\nShip tests.\n\"\"\"").unwrap();
        assert_eq!(
            config.user.agents_md.as_deref(),
            Some("# Rules\nShip tests.")
        );
        assert_eq!(config.user.about, None);
        assert_eq!(
            parse("[user]\nagents_md = \" \"").unwrap().user,
            UserConfig::default()
        );
        let at_cap = "é".repeat(MAX_AGENTS_MD_CHARS);
        let config = parse(&format!("[user]\nagents_md = \"{at_cap}\"")).unwrap();
        assert_eq!(
            config.user.agents_md.map(|a| a.chars().count()),
            Some(MAX_AGENTS_MD_CHARS)
        );
        let over = "a".repeat(MAX_AGENTS_MD_CHARS + 1);
        let error = parse(&format!("[user]\nagents_md = \"{over}\"")).unwrap_err();
        assert!(matches!(error, ConfigError::UserAgentsMd(n) if n == MAX_AGENTS_MD_CHARS + 1));
        assert!(error.to_string().contains("8000"), "{error}");
    }

    #[test]
    fn an_unknown_key_is_refused() {
        assert!(parse("[user]\nname = \"Mark\"").is_err());
    }
}
