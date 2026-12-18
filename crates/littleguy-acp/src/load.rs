//! The kernel of `session/load`: an editor thread outlives a restart (ADR
//! `an-editor-thread-outlives-a-restart`).
//!
//! The assistant has one conversation. A session of the editor attaches to
//! it, so a thread of the editor can go on exactly while that conversation
//! goes on. The id of a session names the conversation that it attached
//! to. A load compares that conversation with the one that goes on now.
//!
//! [`verdict`] and [`replay_from`] are proved in `formal/verus/src/acp_load.rs`.

/// The start of the id of each session that names its conversation.
pub const CONVERSATION_PREFIX: &str = "lg-conversation-";

/// The most turns that a load shows again. A thread longer than that shows
/// its last turns.
pub const MAX_REPLAY: usize = 200;

/// The start of the line that `lg serve` adds to the message of an editor
/// (`littleguy::editor::framed`).
pub const FRAME_START: &str = "\n[From the editor, in the folder `";

/// `text` without the line that `lg serve` added to a message of an
/// editor. So the thread shows the words of the owner, as they were typed.
#[must_use]
pub fn unframed(text: &str) -> &str {
    if !text.ends_with(']') {
        return text;
    }
    text.rfind(FRAME_START)
        .and_then(|at| text.get(..at))
        .unwrap_or(text)
}

/// What a load of a session does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Load {
    /// The conversation of the session goes on now: the thread reopens.
    Attach,
    /// The session named a conversation that ended.
    Ended,
    /// The id names no conversation: an older bridge made it, or the
    /// assistant had no conversation yet.
    Unknown,
}

/// The id of a session on `conversation`. `nonce` keeps two threads on one
/// conversation apart.
#[must_use]
pub fn session_id(conversation: i64, nonce: &str) -> String {
    format!("{CONVERSATION_PREFIX}{conversation}-{nonce}")
}

/// The conversation that the session id `session` names, if it names one.
#[must_use]
pub fn conversation_of(session: &str) -> Option<i64> {
    let rest = session.strip_prefix(CONVERSATION_PREFIX)?;
    let digits = rest.split('-').next().unwrap_or_default();
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// What a load of a session that names `asked` does, while `live` goes on.
#[must_use]
pub const fn verdict(asked: Option<i64>, live: Option<i64>) -> Load {
    // mirror-begin verdict
    match asked {
        None => Load::Unknown,
        Some(asked) => match live {
            Some(live) => {
                if live == asked {
                    Load::Attach
                } else {
                    Load::Ended
                }
            }
            None => Load::Ended,
        },
    }
    // mirror-end verdict
}

/// The first of `turns` turns that a load shows again, when it shows at
/// most `max`.
#[must_use]
#[expect(
    clippy::implicit_saturating_sub,
    reason = "Verus proves this form, and it has no spec of saturating_sub"
)]
pub const fn replay_from(turns: usize, max: usize) -> usize {
    // mirror-begin replay_from
    if turns > max { turns - max } else { 0 }
    // mirror-end replay_from
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn a_session_of_the_live_conversation_reattaches() {
        assert_eq!(verdict(Some(7), Some(7)), Load::Attach);
    }

    #[test]
    fn a_session_of_an_ended_conversation_ends() {
        assert_eq!(verdict(Some(7), Some(9)), Load::Ended);
        assert_eq!(verdict(Some(7), None), Load::Ended);
    }

    #[test]
    fn a_session_that_names_no_conversation_is_unknown() {
        assert_eq!(verdict(None, Some(7)), Load::Unknown);
        assert_eq!(verdict(None, None), Load::Unknown);
    }

    #[test]
    fn an_id_names_its_conversation() {
        assert_eq!(conversation_of(&session_id(42, "18f3a-77-0")), Some(42));
        assert_eq!(conversation_of("lg-conversation-5"), Some(5));
    }

    #[test]
    fn an_older_id_or_a_bad_number_names_none() {
        assert_eq!(conversation_of("18f3a2b-77-0"), None);
        assert_eq!(conversation_of("lg-conversation-"), None);
        assert_eq!(conversation_of("lg-conversation--5-x"), None);
        assert_eq!(conversation_of("lg-conversation-+5-x"), None);
        assert_eq!(conversation_of("lg-conversation-5x-y"), None);
        assert_eq!(
            conversation_of("lg-conversation-99999999999999999999-x"),
            None
        );
    }

    #[test]
    fn a_thread_shows_the_words_of_the_owner_without_the_frame() {
        let framed = "fix it\n[From the editor, in the folder `/w`: editor_read and \
                      editor_edit reach its files. The project tools act on other copies.]";
        assert_eq!(unframed(framed), "fix it");
        assert_eq!(unframed("[a list]"), "[a list]");
        assert_eq!(unframed("plain"), "plain");
        assert_eq!(unframed(""), "");
    }

    #[test]
    fn a_short_thread_shows_whole_and_a_long_one_its_tail() {
        assert_eq!(replay_from(0, MAX_REPLAY), 0);
        assert_eq!(replay_from(MAX_REPLAY, MAX_REPLAY), 0);
        assert_eq!(replay_from(MAX_REPLAY + 1, MAX_REPLAY), 1);
        assert_eq!(replay_from(usize::MAX, 0), usize::MAX);
    }

    proptest! {
        #[test]
        fn each_id_names_its_conversation_back(
            conversation in 0..i64::MAX,
            nonce in "[0-9a-f]{1,16}-[0-9]{1,6}-[0-9]{1,4}",
        ) {
            prop_assert_eq!(conversation_of(&session_id(conversation, &nonce)), Some(conversation));
        }

        #[test]
        fn a_replay_holds_at_most_max_turns_and_ends_at_the_last(
            turns in any::<usize>(),
            max in any::<usize>(),
        ) {
            let from = replay_from(turns, max);
            prop_assert!(from <= turns);
            prop_assert!(turns - from <= max);
            prop_assert_eq!(turns - from, turns.min(max));
        }
    }
}
