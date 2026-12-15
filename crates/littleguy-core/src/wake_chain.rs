//! Where a chain of booked wakes starts (ADR 0023, ADR
//! `the-wake-chain-survives-a-restart`).
//!
//! The assistant books at most 10 wakes since a person last wrote. `memory.db` keeps the time of that message, so a restart keeps
//! the chain. [`chain_start`] is the rule, with no I/O.
//!
//! `formal/verus/src/wake_chain.rs` proves it. The test `verus_mirror`
//! fails when the two bodies drift.

/// The start of the wake chain, in epoch milliseconds, when the daemon
/// builds the wake tools.
///
/// - `stored`: the mark in `memory.db`. `None` when the file has no mark.
/// - `held`: the mark that the daemon holds. It is 0 after a start.
/// - `start_ms`: the time now.
///
/// A stored mark wins over the start time, so a restart starts no new
/// chain. With no stored mark, the chain starts now. A stored mark after
/// now comes from a wrong clock, so the chain starts now. The result is
/// never before `held`, so a reload never moves the chain back past a
/// message of a person.
#[must_use]
pub const fn chain_start(stored: Option<i64>, held: i64, start_ms: i64) -> i64 {
    // mirror-begin chain_start
    let mark = match stored {
        Some(mark) => mark,
        None => start_ms,
    };
    let mark = if mark > start_ms { start_ms } else { mark };
    if held > mark { held } else { mark }
    // mirror-end chain_start
}

#[cfg(test)]
mod tests {
    use super::chain_start;

    #[test]
    fn a_restart_keeps_the_stored_chain() {
        // #131: the daemon held 0 after a start, so each old wake counted.
        assert_eq!(chain_start(Some(5_000), 0, 9_000), 5_000);
    }

    #[test]
    fn a_file_with_no_mark_starts_the_chain_now() {
        assert_eq!(chain_start(None, 0, 9_000), 9_000);
    }

    #[test]
    fn a_reload_never_takes_back_a_message() {
        assert_eq!(chain_start(Some(5_000), 7_000, 9_000), 7_000);
        assert_eq!(chain_start(None, 9_500, 9_000), 9_500);
    }

    #[test]
    fn a_mark_after_now_starts_the_chain_now() {
        // A clock that was ahead wrote the mark. Each new wake is before it,
        // so no wake counts until the chain starts now.
        assert_eq!(chain_start(Some(20_000), 0, 9_000), 9_000);
        assert_eq!(chain_start(Some(i64::MAX), 0, 0), 0);
    }

    #[test]
    fn the_extremes_hold() {
        assert_eq!(chain_start(Some(i64::MIN), i64::MIN, i64::MAX), i64::MIN);
        assert_eq!(chain_start(None, i64::MIN, i64::MAX), i64::MAX);
        assert_eq!(chain_start(None, i64::MAX, i64::MIN), i64::MAX);
    }
}
