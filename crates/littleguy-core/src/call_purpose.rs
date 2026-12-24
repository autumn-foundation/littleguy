//! The purpose of a provider call (ADR `a-provider-call-says-why`): a goal,
//! the task that the assistant works on, and an intent, what one call is
//! for. San Mateo writes both to the call log of the grant.
//!
//! San Mateo refuses a text that is too long or has a control character.
//! So [`line`] makes each text fit first, and a long ask never fails a call.
//!
//! [`source`] says where the goal of a run comes from. A run that no person
//! watches never takes the ask of a person, because a wake or a tool
//! result can steer such a run. `formal/verus/src/call_purpose.rs` proves
//! the rule. The body between the mirror markers matches the proof.
//! `verus_mirror` fails when they drift.

pub use san_mateo::purpose::{MAX_GOAL_CHARS, MAX_INTENT_CHARS};

/// Where the goal of a run comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The message that started the run.
    Ask,
    /// The name of the timer that started the run.
    Timer,
    /// lg does not know what started the run, such as after a crash. A
    /// fixed text says so.
    Unknown,
}

/// Where the goal of a run comes from. `unattended` says that no person
/// watches the run, and `ours` that the message of a person started it.
#[must_use]
pub const fn source(unattended: bool, ours: bool) -> Source {
    // mirror-begin source
    if unattended {
        Source::Timer
    } else if ours {
        Source::Ask
    } else {
        Source::Unknown
    }
    // mirror-end source
}

/// `text` as one line of at most `max` characters, or `None` when it holds
/// no word. Each run of spaces and control characters becomes one space. A
/// longer text ends after a whole word, with `…`.
#[must_use]
pub fn line(text: &str, max: usize) -> Option<String> {
    let mut whole = String::new();
    let words = text
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty());
    for word in words {
        if !whole.is_empty() {
            whole.push(' ');
        }
        whole.push_str(word);
        // The cut needs one character past the limit, and no more.
        if whole.chars().nth(max).is_some() {
            break;
        }
    }
    Some(crate::word_cut::cut(&whole, max)).filter(|cut| !cut.is_empty())
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use san_mateo::CallPurpose;

    use super::*;

    #[test]
    fn only_a_watched_run_that_a_message_started_takes_the_ask() {
        assert_eq!(source(false, true), Source::Ask);
        assert_eq!(source(false, false), Source::Unknown);
        assert_eq!(source(true, true), Source::Timer);
        assert_eq!(source(true, false), Source::Timer);
    }

    #[test]
    fn a_text_becomes_one_line_that_fits() {
        assert_eq!(
            line(" find\tthe\n\nitems\u{7} ", 40).unwrap(),
            "find the items"
        );
        assert_eq!(line("one two three", 9).unwrap(), "one two…");
        assert_eq!(line(" \n\u{0} ", 40), None);
        assert_eq!(line("", 40), None);
    }

    proptest! {
        /// San Mateo takes each text as it is.
        #[test]
        fn san_mateo_takes_each_line(text in any::<String>(), times in 1usize..200) {
            let text = text.repeat(times);
            let purpose = CallPurpose {
                goal: line(&text, MAX_GOAL_CHARS),
                intent: line(&text, MAX_INTENT_CHARS),
            };
            prop_assert_eq!(purpose.clone().checked().unwrap(), purpose);
        }
    }
}
