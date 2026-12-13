//! The `[editor]` section: what an editor may do for the assistant (ADR
//! `the-assistant-in-an-editor`).
//!
//! An editor lends its files to the op of its message without a setting.
//! `run` is different. `editor_run` runs a command in a terminal of the
//! editor, on the machine of the owner, outside every sandbox of
//! littleguy. So it is off until the owner turns it on here, and the
//! editor asks before each command.

use schemars::JsonSchema;
use serde::Deserialize;

/// The `[editor]` section as the file holds it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct RawEditor {
    /// Whether the assistant may run a command in a terminal of the editor
    /// (`editor_run`). The command runs on the machine of the editor,
    /// outside every sandbox, and the editor asks before each one. Off by
    /// default.
    run: Option<bool>,
}

/// What an editor may do for the assistant.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EditorConfig {
    /// Whether `editor_run` exists. Off by default.
    pub run: bool,
}

impl From<RawEditor> for EditorConfig {
    fn from(raw: RawEditor) -> Self {
        Self {
            run: raw.run.unwrap_or(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::Config;

    use super::*;

    fn parse(text: &str) -> Config {
        Config::parse(&format!("owner = \"mark\"\n{text}")).unwrap()
    }

    #[test]
    fn run_is_off_until_the_owner_turns_it_on() {
        assert_eq!(parse("").editor, None);
        assert_eq!(parse("[editor]").editor, Some(EditorConfig { run: false }));
        assert_eq!(
            parse("[editor]\nrun = true").editor,
            Some(EditorConfig { run: true })
        );
        let unknown = Config::parse("owner = \"mark\"\n[editor]\nterminal = true");
        assert!(unknown.is_err());
    }
}
