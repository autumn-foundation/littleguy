//! Whether a reflex speaks, and whether it changes what the agent does
//! (ADR `a-reflex-answers-a-move`).
//!
//! A reflex adds a short text to the result of a call. In some ops it
//! matches but stays silent. The two groups of ops then show whether the
//! agent does the expected thing more often with the text than without it.
//!
//! The Verus mirror is `formal/verus/src/reflex_verdict.rs`.

use serde::{Deserialize, Serialize};

/// The fewest ops in each arm before a verdict.
pub const MIN_ARM: u64 = 20;

/// The most ops of one arm that a verdict reads. It keeps the products
/// inside a `u64`.
pub const MAX_ARM: u64 = 1_000_000;

/// One op in this many is held back.
pub const HOLD_OUT: u64 = 4;

/// The most reflex texts that reach one op.
pub const MAX_TEXTS: u32 = 3;

/// The ops of one reflex text, by arm.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Arms {
    /// The ops where the reflex spoke.
    pub shown: u64,
    /// The ops of `shown` that did the expected thing.
    pub shown_did: u64,
    /// The ops where the reflex matched and was held back.
    pub held: u64,
    /// The ops of `held` that did the expected thing.
    pub held_did: u64,
}

impl Arms {
    /// The arms with the other ops in `did`. A log that counts the ops where
    /// a thing never came gives the ops where it came.
    #[must_use]
    pub const fn turned(self) -> Self {
        Self {
            shown_did: self.shown.saturating_sub(self.shown_did),
            held_did: self.held.saturating_sub(self.held_did),
            ..self
        }
    }
}

/// What the two arms say about a reflex.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// An arm has too few ops.
    Measuring,
    /// The agent does the expected thing more often with the text.
    Works,
    /// The text changes too little.
    Quiet,
}

/// Whether a reflex may speak at all.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Switch {
    /// The owner turned it off.
    #[serde(rename = "off")]
    Off,
    /// It speaks until its verdict is [`Verdict::Quiet`].
    #[default]
    #[serde(rename = "measured")]
    On,
    /// It speaks whatever its verdict: the owner wrote it, or turned it on
    /// again.
    #[serde(rename = "always")]
    Kept,
}

impl Switch {
    /// Each position, in the order that the owner sees them.
    pub const ALL: [Self; 3] = [Self::Off, Self::On, Self::Kept];

    /// The word of the position, for the owner, the store and the socket.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::On => "measured",
            Self::Kept => "always",
        }
    }

    /// The position with this word.
    #[must_use]
    pub fn of_word(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|switch| switch.word() == word)
    }
}

/// What a reflex does with a match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    /// It adds its text.
    Speak,
    /// It stays silent, and the op counts in the held arm.
    Hold,
    /// It stays silent, and the op does not count.
    Rest,
}

impl Act {
    /// The word of the act in the log.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Speak => "speak",
            Self::Hold => "hold",
            Self::Rest => "rest",
        }
    }
}

/// Whether a share of `shown_did` in `shown` is 10 points or more above a
/// share of `held_did` in `held`. The compare uses whole numbers.
#[must_use]
pub const fn lifts(shown: u64, shown_did: u64, held: u64, held_did: u64) -> bool {
    // mirror-begin lifts
    10 * (shown_did * held) >= 10 * (held_did * shown) + shown * held
    // mirror-end lifts
}

/// The verdict on two arms.
#[must_use]
pub const fn verdict(arms: Arms) -> Verdict {
    // mirror-begin verdict
    if arms.shown < MIN_ARM
        || arms.held < MIN_ARM
        || arms.shown > MAX_ARM
        || arms.held > MAX_ARM
        || arms.shown_did > arms.shown
        || arms.held_did > arms.held
    {
        Verdict::Measuring
    } else if lifts(arms.shown, arms.shown_did, arms.held, arms.held_did) {
        Verdict::Works
    } else {
        Verdict::Quiet
    }
    // mirror-end verdict
}

/// Whether the op with `hash` goes to the held arm, one op in `hold_out`.
/// Zero holds nothing back.
#[must_use]
pub const fn held_back(hash: u64, hold_out: u64) -> bool {
    // mirror-begin held_back
    if hold_out == 0 {
        false
    } else {
        let rest = hash % hold_out;
        rest == 0
    }
    // mirror-end held_back
}

/// What a reflex does with a match.
///
/// `said` says that it already spoke of this subject in the op, and
/// `texts` counts the texts of the op so far, held back or not. Both arms
/// stop at the same number, so they do the same work.
#[must_use]
pub const fn act(switch: Switch, verdict: Verdict, held: bool, said: bool, texts: u32) -> Act {
    // mirror-begin act
    if matches!(switch, Switch::Off)
        || said
        || texts >= MAX_TEXTS
        || (matches!(verdict, Verdict::Quiet) && !matches!(switch, Switch::Kept))
    {
        Act::Rest
    } else if held {
        Act::Hold
    } else {
        Act::Speak
    }
    // mirror-end act
}

/// Whether the verdict can change what [`act`] does. When it cannot, no
/// caller has to count the ops of the log for it.
#[must_use]
pub const fn needs_verdict(switch: Switch, texts: u32) -> bool {
    // mirror-begin needs_verdict
    matches!(switch, Switch::On) && texts < MAX_TEXTS
    // mirror-end needs_verdict
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn arms(shown: u64, shown_did: u64, held: u64, held_did: u64) -> Arms {
        Arms {
            shown,
            shown_did,
            held,
            held_did,
        }
    }

    #[test]
    fn a_small_arm_is_still_measured() {
        assert_eq!(verdict(Arms::default()), Verdict::Measuring);
        assert_eq!(verdict(arms(60, 60, 19, 0)), Verdict::Measuring);
        assert_eq!(verdict(arms(19, 19, 20, 0)), Verdict::Measuring);
    }

    #[test]
    fn ten_points_is_the_line() {
        // 40% against 30% is exactly 10 points.
        assert_eq!(verdict(arms(20, 8, 20, 6)), Verdict::Works);
        assert_eq!(verdict(arms(100, 39, 20, 6)), Verdict::Quiet);
        assert_eq!(verdict(arms(20, 6, 20, 6)), Verdict::Quiet);
        // A text that makes the thing rarer is no gain.
        assert_eq!(verdict(arms(20, 0, 20, 20)), Verdict::Quiet);
    }

    #[test]
    fn turned_arms_count_the_other_ops() {
        assert_eq!(arms(20, 8, 10, 0).turned(), arms(20, 12, 10, 10));
        assert_eq!(arms(20, 8, 10, 0).turned().turned(), arms(20, 8, 10, 0));
    }

    #[test]
    fn counts_that_cannot_be_right_give_no_verdict() {
        assert_eq!(verdict(arms(20, 21, 20, 0)), Verdict::Measuring);
        assert_eq!(verdict(arms(u64::MAX, 0, u64::MAX, 0)), Verdict::Measuring);
    }

    #[test]
    fn each_switch_has_one_word_everywhere() {
        for switch in Switch::ALL {
            assert_eq!(Switch::of_word(switch.word()), Some(switch));
            let json = serde_json::to_value(switch).unwrap();
            assert_eq!(json, switch.word());
        }
        assert_eq!(Switch::of_word("on"), None);
        assert_eq!(Switch::default(), Switch::On);
    }

    #[test]
    fn one_op_in_four_is_held_back() {
        assert_eq!((0..400).filter(|&hash| held_back(hash, 4)).count(), 100);
        assert_eq!((0..400).filter(|&hash| held_back(hash, 0)).count(), 0);
    }

    #[test]
    fn a_quiet_reflex_rests_unless_the_owner_keeps_it() {
        let say = |switch, verdict| act(switch, verdict, false, false, 0);
        assert_eq!(say(Switch::On, Verdict::Quiet), Act::Rest);
        assert_eq!(say(Switch::Kept, Verdict::Quiet), Act::Speak);
        assert_eq!(say(Switch::On, Verdict::Measuring), Act::Speak);
        assert_eq!(say(Switch::On, Verdict::Works), Act::Speak);
    }

    #[test]
    fn a_verdict_that_is_not_needed_changes_nothing() {
        let verdicts = [Verdict::Measuring, Verdict::Works, Verdict::Quiet];
        for switch in Switch::ALL {
            for texts in 0..=MAX_TEXTS + 1 {
                let acts = |held, said| verdicts.map(|one| act(switch, one, held, said, texts));
                let same = [(false, false), (false, true), (true, false), (true, true)]
                    .into_iter()
                    .all(|(held, said)| {
                        let [first, rest @ ..] = acts(held, said);
                        rest.iter().all(|one| *one == first)
                    });
                assert_eq!(needs_verdict(switch, texts), !same, "{switch:?} {texts}");
            }
        }
    }

    #[test]
    fn a_reflex_rests_when_it_spoke_or_the_op_is_full_or_it_is_off() {
        let works = Verdict::Works;
        assert_eq!(act(Switch::Off, works, false, false, 0), Act::Rest);
        assert_eq!(act(Switch::Kept, works, false, true, 0), Act::Rest);
        assert_eq!(act(Switch::Kept, works, false, false, 2), Act::Speak);
        assert_eq!(act(Switch::Kept, works, false, false, 3), Act::Rest);
        assert_eq!(act(Switch::Kept, works, true, false, 0), Act::Hold);
        assert_eq!(act(Switch::On, works, true, false, 3), Act::Rest);
    }
}
