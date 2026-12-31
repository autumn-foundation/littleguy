//! The reflex kernel (ADR `a-code-search-asks-the-index`): how a reflex on
//! one tool call ends, and how much text it may add.
//!
//! A reflex looks at the call of a tool, asks another source, and adds what
//! that source knows to the result. It never changes the call, and it says
//! nothing when it has nothing to say. [`end`] decides that from the
//! counts alone. [`fits`] holds the limit of the text.
//!
//! `formal/verus/src/reflex.rs` proves both. Each body between the mirror
//! markers matches the proof.

/// How a reflex on one call ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// The call failed, so there is no result to add to.
    Failed,
    /// The call matched, but it names nothing to ask about.
    Plain,
    /// The run already got an answer about each name.
    Again,
    /// The source did not answer in time, or it failed.
    Late,
    /// The source answered, and it knows none of the names.
    Unknown,
    /// The result got the text.
    Added,
}

impl End {
    /// The word of the end in the log.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Failed => "failed",
            Self::Plain => "plain",
            Self::Again => "again",
            Self::Late => "late",
            Self::Unknown => "unknown",
            Self::Added => "added",
        }
    }
}

/// How the reflex on one call ends. `ran` says that the call itself
/// succeeded. It named `names` things, and the reflex asked about `asked`
/// of them. The source answered about `answered`, and it knows `known`.
#[must_use]
pub const fn end(ran: bool, names: usize, asked: usize, answered: usize, known: usize) -> End {
    // mirror-begin end
    if !ran {
        End::Failed
    } else if names == 0 {
        End::Plain
    } else if asked == 0 {
        End::Again
    } else if known > 0 {
        End::Added
    } else if answered < asked {
        End::Late
    } else {
        End::Unknown
    }
    // mirror-end end
}

/// Whether `next` more bytes fit after `used` bytes, with `limit` bytes at
/// most.
#[must_use]
pub const fn fits(used: usize, next: usize, limit: usize) -> bool {
    // mirror-begin fits
    used <= limit && next <= limit - used
    // mirror-end fits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reflex_adds_text_only_to_a_call_that_ran_and_only_when_the_source_knows() {
        assert_eq!(end(true, 2, 2, 1, 1), End::Added);
        assert_eq!(end(false, 2, 2, 2, 2), End::Failed);
        assert_eq!(end(true, 0, 0, 0, 0), End::Plain);
        assert_eq!(end(true, 1, 0, 0, 0), End::Again);
        assert_eq!(end(true, 1, 1, 0, 0), End::Late);
        assert_eq!(end(true, 1, 1, 1, 0), End::Unknown);
    }

    #[test]
    fn each_end_has_its_own_word() {
        let ends = [
            End::Failed,
            End::Plain,
            End::Again,
            End::Late,
            End::Unknown,
            End::Added,
        ];
        let words: std::collections::BTreeSet<&str> = ends.into_iter().map(End::word).collect();
        assert_eq!(words.len(), ends.len());
    }

    #[test]
    fn the_text_never_passes_its_limit() {
        assert!(fits(0, 10, 10));
        assert!(!fits(1, 10, 10));
        assert!(!fits(11, 0, 10));
        assert!(!fits(1, usize::MAX, 10));
    }
}
