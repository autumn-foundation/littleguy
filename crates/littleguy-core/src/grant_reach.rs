//! The reach of a provider call (ADR `calls-through-a-grant`): whether a
//! tool call may write through the San Mateo grant of the owner, or goes
//! through a child grant that only reads.
//!
//! A call of a run that a person watches takes the grant of the owner. The
//! approval gate decides each write there. A run that no person watches
//! gets the read grant, so San Mateo refuses a write also when a gate of lg
//! fails. One exception holds: the owner named the tool in `[permissions]
//! tools`, which is an approval ahead of time (ADR `one-permission-model`).
//! A tool that always asks, such as `api_send`, never takes the exception.
//!
//! A run that lg does not know is a run that no person watches. So an error
//! goes the safe way.
//!
//! `formal/verus/src/grant_reach.rs` proves the rule. The body between the
//! mirror markers matches the proof. `verus_mirror` fails when they drift.

/// What a provider call may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// The grant of the owner: reads and writes.
    Full,
    /// A child grant for `GET`, `HEAD` and `OPTIONS` only.
    Read,
}

/// Whether a call may write. `watched` says that a person watches its run,
/// `named` that the owner named the tool for the other runs, and `asks`
/// that each call of the tool waits for the owner.
#[must_use]
pub const fn may_write(watched: bool, named: bool, asks: bool) -> bool {
    // mirror-begin may_write
    watched || (named && !asks)
    // mirror-end may_write
}

/// The [`Reach`] of a call, by [`may_write`].
#[must_use]
pub const fn reach(watched: bool, named: bool, asks: bool) -> Reach {
    if may_write(watched, named, asks) {
        Reach::Full
    } else {
        Reach::Read
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_named_tool_writes_with_no_person_watching() {
        for (named, asks) in [(false, false), (false, true), (true, false), (true, true)] {
            assert_eq!(reach(true, named, asks), Reach::Full);
        }
        assert_eq!(reach(false, false, false), Reach::Read);
        assert_eq!(reach(false, false, true), Reach::Read);
        assert_eq!(reach(false, true, true), Reach::Read);
        assert_eq!(reach(false, true, false), Reach::Full);
    }
}
