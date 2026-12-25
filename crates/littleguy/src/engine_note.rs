//! The note that the engine writes in the conversation after an undo (ADR
//! `the-owner-undoes-a-step`).
//!
//! The engine sends the note as a user message, so that the model reads it.
//! No person wrote it, and it opens no turn. So each reader that looks for a
//! person or for the start of a turn asks this module (issue #657).

use autumn_harvest_agent::reversibility::UNDO_NOTE_HEAD;
use autumn_harvest_agent::{ChatMessage, ChatRole, ContentPart};

/// Whether `text` is the note of an undo.
///
/// Give the text as the transcript holds it. By default, the message of a
/// person starts with a clock line, so its words do not match.
#[must_use]
pub fn is_text(text: &str) -> bool {
    text.starts_with(UNDO_NOTE_HEAD)
}

/// Whether `message` is the note of an undo.
#[must_use]
pub fn is_note(message: &ChatMessage) -> bool {
    message.role == ChatRole::User
        && matches!(message.content.as_slice(), [ContentPart::Text(text)] if is_text(text))
}

/// Whether `message` opens a turn: a user message that is not the note of
/// an undo. A person, a colleague or a tick prompt opens one.
#[must_use]
pub fn opens_turn(message: &ChatMessage) -> bool {
    message.role == ChatRole::User && !is_note(message)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// The note of an undo, as the engine writes it.
    pub fn note() -> ChatMessage {
        let text =
            format!("{UNDO_NOTE_HEAD} Newest first: call c1 (round 2, position 0): restored;");
        ChatMessage::text(ChatRole::User, text)
    }

    #[test]
    fn only_the_note_of_the_engine_opens_no_turn() {
        assert!(is_note(&note()) && !opens_turn(&note()));
        let said = |role, text: &str| ChatMessage::text(role, text);
        assert!(opens_turn(&said(ChatRole::User, "hi")));
        let quoted = format!("[littleguy clock] Monday\n{UNDO_NOTE_HEAD} Why?");
        assert!(opens_turn(&said(ChatRole::User, &quoted)));
        assert!(!opens_turn(&said(ChatRole::Assistant, UNDO_NOTE_HEAD)));
        assert!(!is_note(&said(ChatRole::Assistant, UNDO_NOTE_HEAD)));
    }
}
