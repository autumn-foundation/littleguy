//! The `[reversibility]` section (ADR `write-reversibility-in-shadow`, ADR
//! `the-owner-undoes-a-step`).
//!
//! The engine can class each tool call by what it changes and whether it
//! can be taken back. Under `shadow`, it records each class and counts
//! what the gate of `enforce` would do, and no decision changes. The
//! counts tell the owner whether `enforce` is usable. Under `enforce`,
//! the gate asks before each step that nobody can take back, and the owner
//! can undo the earlier steps of an op that waits.

use schemars::JsonSchema;
use serde::Deserialize;

/// How the engine treats the reversibility of each tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReversibilityMode {
    /// The engine records nothing. The default.
    #[default]
    Off,
    /// The engine records the class of each call and counts what
    /// `enforce` would do. No decision changes.
    Shadow,
    /// The engine asks before each step that nobody can take back, and
    /// the owner can undo a step from an approval.
    Enforce,
}

impl ReversibilityMode {
    /// The word of the mode in `lg.toml`.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Shadow => "shadow",
            Self::Enforce => "enforce",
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
    /// Ask before each step that nobody can take back. The owner can undo
    /// an earlier step of an op that waits. It only adds asks.
    Enforce,
}

/// The `[reversibility]` section as the file holds it: the class of each
/// tool call, recorded beside the gate, or enforced on top of it.
#[derive(Debug, Clone, Copy, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct RawReversibility {
    /// `off` (the default), `shadow` or `enforce`. Run `shadow` first: its
    /// counts show how many calls `enforce` would stop. A change waits for
    /// the next start.
    #[serde(default)]
    mode: RawMode,
}

/// The reversibility section. Each mode of the file is a mode that runs.
pub(super) const fn reversibility(raw: RawReversibility) -> ReversibilityConfig {
    let mode = match raw.mode {
        RawMode::Off => ReversibilityMode::Off,
        RawMode::Shadow => ReversibilityMode::Shadow,
        RawMode::Enforce => ReversibilityMode::Enforce,
    };
    ReversibilityConfig { mode }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ConfigError;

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
    fn enforce_parses() {
        let enforce = parse("[reversibility]\nmode = \"enforce\"").unwrap();
        assert_eq!(
            enforce.reversibility.map(|section| section.mode),
            Some(ReversibilityMode::Enforce)
        );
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
        assert_eq!(ReversibilityMode::Enforce.word(), "enforce");
    }
}
