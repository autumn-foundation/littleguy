//! What an assistant turn with no content looks like on the wire.
//!
//! A limit can cut a turn inside its only tool call. The adapter drops the
//! cut call, so the engine stores an answer with no content. The Messages
//! API refuses an empty message, and then each later message of the
//! conversation fails (issue #462). So each adapter sends [`NO_ANSWER`] in
//! place of the empty turn. The stored transcript stays as it is, so a
//! conversation that already holds an empty turn works again.

/// The text of an assistant turn that has no text and no tool call.
pub const NO_ANSWER: &str = "(This turn ended before it held an answer.)";

/// Whether `text` holds nothing but white space. The Messages API refuses
/// such a text block.
pub fn is_blank(text: &str) -> bool {
    text.trim().is_empty()
}
