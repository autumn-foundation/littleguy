//! The `[reversibility]` section (ADR `write-reversibility-in-shadow`).
//!
//! The engine can class each tool call by what it changes and whether it
//! can be taken back. Under `shadow`, it records each class and counts
//! what the gate of `enforce` would do, and no decision changes. The
//! counts tell the owner whether `enforce` would be usable. This build
//! refuses `enforce`: it needs an undo that no tool here gives yet.

use schemars::JsonSchema;
use serde::Deserialize;

use super::ConfigError;

/// How the engine treats the reversibility of each tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReversibilityMode {
    /// The engine records nothing. The default.
    #[default]
    Off,
    /// The engine records the class of each call and counts what
    /// `enforce` would do. No decision changes.
    Shadow,
}

impl ReversibilityMode {
    /// The word of the mode in `lg.toml`.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Shadow => "shadow",
        }
    }
}

/// The `[reversibility]` section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReversibilityConfig {
    /// The mode of each op of the assistant.
    pub mode: ReversibilityMode,
}

/// The mode as the file holds it.
#[derive(Debug, Clone, Copy, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub(super) enum RawMode {
    /// Record nothing.
    #[default]
    Off,
    /// Record the class of each tool call and count what `enforce` would
    /// do. No decision changes.
    Shadow,
    /// Refused for now: no tool of `lg` can take back its own write yet.
    Enforce,
}

/// The `[reversibility]` section as the file holds it: the class of each
/// tool call, recorded beside the gate and never in its place.
#[derive(Debug, Clone, Copy, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct RawReversibility {
    /// `off` (the default) or `shadow`. `enforce` is refused.
    #[serde(default)]
    mode: RawMode,
}

/// Checks the reversibility section.
pub(super) fn reversibility(raw: RawReversibility) -> Result<ReversibilityConfig, ConfigError> {
    let mode = match raw.mode {
        RawMode::Off => ReversibilityMode::Off,
        RawMode::Shadow => ReversibilityMode::Shadow,
        RawMode::Enforce => {
            return Err(ConfigError::Reversibility(String::from(
                "mode = \"enforce\" is not supported yet. Use mode = \"shadow\" to count what \
                 enforce would ask and deny, with no decision changed",
            )));
        }
    };
    Ok(ReversibilityConfig { mode })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<crate::Config, ConfigError> {
        crate::Config::parse(&format!("owner = \"mark\"\n{text}"))
    }

    #[test]
    fn no_section_is_off() {
        assert_eq!(parse("").unwrap().reversibility, None);
    }

    #[test]
    fn off_and_shadow_parse() {
        let off = parse("[reversibility]\nmode = \"off\"").unwrap();
        assert_eq!(
            off.reversibility,
            Some(ReversibilityConfig {
                mode: ReversibilityMode::Off
            })
        );
        let shadow = parse("[reversibility]\nmode = \"shadow\"").unwrap();
        assert_eq!(
            shadow.reversibility.map(|section| section.mode),
            Some(ReversibilityMode::Shadow)
        );
        let empty = parse("[reversibility]").unwrap();
        assert_eq!(
            empty.reversibility.map(|section| section.mode),
            Some(ReversibilityMode::Off)
        );
    }

    #[test]
    fn enforce_is_refused_and_the_message_names_shadow() {
        let error = parse("[reversibility]\nmode = \"enforce\"")
            .unwrap_err()
            .to_string();
        assert!(error.contains("enforce"), "{error}");
        assert!(error.contains("mode = \"shadow\""), "{error}");
    }

    #[test]
    fn an_unknown_mode_or_key_is_refused() {
        assert!(parse("[reversibility]\nmode = \"loud\"").is_err());
        assert!(parse("[reversibility]\nceiling = \"shadow\"").is_err());
    }

    #[test]
    fn each_mode_has_its_word() {
        assert_eq!(ReversibilityMode::Off.word(), "off");
        assert_eq!(ReversibilityMode::Shadow.word(), "shadow");
    }
}
