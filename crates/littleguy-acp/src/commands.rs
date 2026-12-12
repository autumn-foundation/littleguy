//! The slash commands of an editor.
//!
//! The editor shows each one when the owner types `/`. The bridge sends a
//! prompt that starts with one of them as an `editor_command`. The daemon
//! runs the owner request that it names and answers with the text that
//! `lg` prints for it.

/// One slash command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Command {
    /// The name, without its slash.
    pub name: &'static str,
    /// What it does.
    pub description: &'static str,
    /// The hint for its argument, if it takes one.
    pub hint: Option<&'static str>,
}

/// Each slash command, in the order the editor shows them.
pub const COMMANDS: [Command; 6] = [
    Command {
        name: "new",
        description: "Start a new conversation. Memory, notes and the workspace stay.",
        hint: None,
    },
    Command {
        name: "approvals",
        description: "List the calls that wait for your approval.",
        hint: None,
    },
    Command {
        name: "ahead",
        description: "Show what wakes the assistant next.",
        hint: Some("hours, 48 by default"),
    },
    Command {
        name: "lately",
        description: "Show what the assistant did on its own lately.",
        hint: Some("hours, 24 by default"),
    },
    Command {
        name: "spend",
        description: "Show what the assistant spent on models.",
        hint: Some("days, 7 by default"),
    },
    Command {
        name: "recall",
        description: "Search the memory of the assistant by meaning.",
        hint: Some("what to look for"),
    },
];

/// The command that `text` starts with, and the rest of the line, when
/// `text` is one line that starts with a known command.
#[must_use]
pub fn split(text: &str) -> Option<(Command, &str)> {
    let line = text.trim();
    if line.contains('\n') {
        return None;
    }
    let rest = line.strip_prefix('/')?;
    let (name, argument) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    COMMANDS
        .into_iter()
        .find(|command| command.name == name)
        .map(|command| (command, argument.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_known_command_splits_from_its_argument() {
        let (command, argument) = split("  /ahead 12 ").unwrap();
        assert_eq!(command.name, "ahead");
        assert_eq!(argument, "12");
        let (command, argument) = split("/recall the deploy key").unwrap();
        assert_eq!(command.name, "recall");
        assert_eq!(argument, "the deploy key");
        let (command, argument) = split("/new").unwrap();
        assert_eq!(command.name, "new");
        assert_eq!(argument, "");
    }

    #[test]
    fn text_that_is_no_command_stays_a_message() {
        assert_eq!(split("hello /new"), None);
        assert_eq!(split("/unknown thing"), None);
        assert_eq!(split("/new\nand more"), None);
        assert_eq!(split("/"), None);
        assert_eq!(split("/news"), None);
    }

    #[test]
    fn every_command_has_a_unique_name_and_a_description() {
        for (i, command) in COMMANDS.iter().enumerate() {
            assert_ne!(command.description, "");
            assert!(
                COMMANDS[i + 1..]
                    .iter()
                    .all(|other| other.name != command.name)
            );
        }
    }
}
