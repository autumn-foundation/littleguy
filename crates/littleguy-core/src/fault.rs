//! Whose fault a failed tool call is (ADR `a-fault-has-an-owner`).
//!
//! The kind of an error says whether the call changed something
//! ([`crate::refusal`]). It does not say who has to act. A wrong argument
//! and a server that is off can both be `Refused`: neither call changed
//! anything. So the place that knows marks the span of the call. zerg reads
//! the mark for its tool weather.
//!
//! A call with no mark reads by its kind: `Refused` is a fault of the
//! agent, and any other kind is a fault of the service.

/// The span field of the mark. The span of a tool call leaves it empty.
pub const FIELD: &str = "lg.tool.fault";

/// The `_meta` key of an MCP result that says whose fault its error is. The
/// MCP servers of zerg send it.
pub const META: &str = "zerg/fault";

/// Who has to act on a failed call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// The agent called it wrong, such as with a bad argument or too early.
    Agent,
    /// The tool or a service behind it did not work.
    Service,
}

impl Fault {
    /// The word of the mark.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Service => "service",
        }
    }

    /// The fault that `word` names, or `None` for another word.
    #[must_use]
    pub fn of(word: &str) -> Option<Self> {
        [Self::Agent, Self::Service]
            .into_iter()
            .find(|fault| fault.word() == word)
    }

    /// Marks the span of the tool call that runs now. The last mark counts.
    /// Outside of such a span this does nothing.
    pub fn mark(self) {
        tracing::Span::current().record(FIELD, self.word());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_word_names_its_fault() {
        for fault in [Fault::Agent, Fault::Service] {
            assert_eq!(Fault::of(fault.word()), Some(fault));
        }
        assert_eq!(Fault::of("Agent"), None);
        assert_eq!(Fault::of(""), None);
        // With no span, a mark does nothing.
        Fault::Agent.mark();
    }
}
