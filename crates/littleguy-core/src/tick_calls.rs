//! The tick call kernel (ADR `a-tick-calls-named-tools`): whether a tick
//! may make one call.
//!
//! A tick has no person watching. With `[permissions] unattended =
//! ["workspace"]` it may read, keep its notes and change its own workspace.
//! The owner may also name a few tools in `[permissions] tools`, and give
//! each a cap of calls in a day in `[permissions.caps]` (ADR
//! `one-permission-model`). A coordinator then nudges its children on a
//! tick, and a heartbeat posts to the board.
//!
//! A call passes when the plain tick rule allows it. Otherwise it passes
//! only when the owner named its tool, the cap is at most
//! [`MAX_TICK_CALLS`], and fewer calls than the cap ran in the last day.
//!
//! `formal/verus/src/tick_calls.rs` proves that when the plain rule refuses
//! a call, only a listed tool can pass and the call fits under its cap.
//! The proof takes `used` as input. The daemon sets the rolling window and
//! the store counts the calls. Neither step is part of the proof.
//! `verus_mirror` checks that the marked bodies match.

/// The window of a cap: one day, in milliseconds.
pub const DAY_MS: i64 = 86_400_000;

/// The largest cap that the owner may give one tool.
pub const MAX_TICK_CALLS: u32 = 1_000;

/// Whether a tick may make a call.
///
/// - `plain`: the plain tick rule allows the call.
/// - `listed`: the owner gave its tool a cap in `[permissions.caps]`.
/// - `used`: the calls of that tool that ticks made in the last day.
/// - `cap`: the cap of that tool.
#[must_use]
pub const fn tick_verdict(plain: bool, listed: bool, used: u32, cap: u32) -> bool {
    // mirror-begin tick_verdict
    plain || (listed && cap <= 1000 && used < cap)
    // mirror-end tick_verdict
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn the_bound_is_the_proved_bound() {
        assert_eq!(MAX_TICK_CALLS, 1_000);
        assert!(tick_verdict(false, true, 0, MAX_TICK_CALLS));
        assert!(!tick_verdict(false, true, 0, MAX_TICK_CALLS + 1));
    }

    #[test]
    fn a_plain_call_passes_whatever_the_count() {
        assert!(tick_verdict(true, false, 0, 0));
        assert!(tick_verdict(true, true, u32::MAX, 1));
    }

    #[test]
    fn a_tool_that_the_owner_did_not_name_never_passes() {
        assert!(!tick_verdict(false, false, 0, 6));
    }

    #[test]
    fn the_last_call_under_the_cap_passes_and_the_next_does_not() {
        assert!(tick_verdict(false, true, 5, 6));
        assert!(!tick_verdict(false, true, 6, 6));
        assert!(!tick_verdict(false, true, 0, 0));
    }

    proptest! {
        #[test]
        fn calls_that_pass_never_pass_the_cap(cap in 0_u32..=MAX_TICK_CALLS, tries in 0_u32..3_000) {
            // Each passed call adds one to the count of the day.
            let mut used = 0_u32;
            for _ in 0..tries {
                if tick_verdict(false, true, used, cap) {
                    used += 1;
                }
            }
            prop_assert!(used <= cap);
            prop_assert_eq!(used, tries.min(cap));
        }
    }
}
