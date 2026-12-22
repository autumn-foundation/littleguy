//! Where the answer of a tick goes (ADR `heartbeat-news-reaches-a-chat`).
//!
//! The engine hands each answer of an op to the delivery of the daemon.
//! Only two kinds of tick write to a chat: the morning brief and the
//! heartbeat. Each one has a user of its own. The web chat keeps every
//! answer in any case, because it stays in the transcript.
//!
//! `formal/verus/src/tick_target.rs` proves [`target`]. The body between
//! the mirror markers matches the proof. `verus_mirror` fails when they
//! drift.

/// The kind of a tick, from the wake that the engine timer held, as far as a chat
/// cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TickKind {
    /// Nothing yet, a reflection, or a wake that the assistant booked. Its
    /// answer stays in the web chat.
    #[default]
    Other,
    /// A morning brief.
    Brief,
    /// A heartbeat.
    Heartbeat,
}

/// Whose user gets an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// Nobody. The answer stays in the web chat.
    Nobody,
    /// The user of `[brief] to`.
    Brief,
    /// The user of `[heartbeat] deliver`.
    Heartbeat,
}

/// Which of the two deliveries is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct On {
    /// `[brief]` is in the config.
    pub brief: bool,
    /// `[heartbeat] deliver` names a chat user.
    pub heartbeat: bool,
}

/// Who gets the answer of one op.
///
/// - `tick` is false for an op that a person started. Its channel sends
///   that answer itself.
/// - `answered` is false when a bound or a failure ended the tick early.
///   A brief says so in the chat, once a day. A heartbeat does not: with
///   the provider down, it would write to the owner at each tick.
#[must_use]
pub const fn target(tick: bool, kind: TickKind, answered: bool, on: On) -> Target {
    // mirror-begin target
    match kind {
        TickKind::Brief if tick && on.brief => Target::Brief,
        TickKind::Heartbeat if tick && on.heartbeat && answered => Target::Heartbeat,
        TickKind::Brief | TickKind::Heartbeat | TickKind::Other => Target::Nobody,
    }
    // mirror-end target
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn on(brief: bool, heartbeat: bool) -> On {
        On { brief, heartbeat }
    }

    #[test]
    fn each_tick_goes_to_its_own_user() {
        assert_eq!(
            target(true, TickKind::Brief, true, on(true, true)),
            Target::Brief
        );
        assert_eq!(
            target(true, TickKind::Heartbeat, true, on(true, true)),
            Target::Heartbeat
        );
        assert_eq!(
            target(true, TickKind::Other, true, on(true, true)),
            Target::Nobody
        );
    }

    #[test]
    fn a_tick_never_borrows_the_user_of_the_other() {
        assert_eq!(
            target(true, TickKind::Brief, true, on(false, true)),
            Target::Nobody
        );
        assert_eq!(
            target(true, TickKind::Heartbeat, true, on(true, false)),
            Target::Nobody
        );
    }

    #[test]
    fn an_early_stop_reaches_the_chat_only_from_a_brief() {
        assert_eq!(
            target(true, TickKind::Brief, false, on(true, true)),
            Target::Brief
        );
        assert_eq!(
            target(true, TickKind::Heartbeat, false, on(true, true)),
            Target::Nobody
        );
    }

    #[test]
    fn the_answer_to_a_person_goes_to_no_tick_user() {
        for kind in [TickKind::Other, TickKind::Brief, TickKind::Heartbeat] {
            assert_eq!(target(false, kind, true, on(true, true)), Target::Nobody);
        }
    }
}
