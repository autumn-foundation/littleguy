//! The resend kernel (issue #243, ADR `a-broken-call-sends-again`): whether
//! a call that failed goes once more on a fresh connection.
//!
//! A Sprite pause drops each open connection (ADR 0051). On the wake, a
//! call that was in flight, or that took a pooled connection, fails before
//! any answer comes. The next call on a new connection works. So lg sends
//! such a call once more, at once, on a connection that it opens for it.
//!
//! - `broke`: the send failed before any answer came. The connection did
//!   not open, or it closed under the request.
//! - `timed_out`: the send ran out of time. A slow host is not a broken
//!   connection, and a second wait would double the delay.
//! - `repeatable`: a second send changes nothing that the first did not.
//!   A batch submit is not: a lost answer can hide a batch that was made.
//! - `sent`: the sends of the call so far.
//!
//! `formal/verus/src/resend.rs` proves that a call goes twice at most, and
//! that a call that is not repeatable, or that timed out, goes once. The
//! body between the mirror markers matches the proof.

/// Whether the call goes once more: see the module comment.
#[must_use]
pub const fn resend(broke: bool, timed_out: bool, repeatable: bool, sent: u32) -> bool {
    // mirror-begin
    broke && !timed_out && repeatable && sent == 1
    // mirror-end
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn a_broken_repeatable_call_goes_once_more() {
        assert!(resend(true, false, true, 1));
    }

    #[test]
    fn a_second_failure_ends_the_call() {
        assert!(!resend(true, false, true, 2));
    }

    #[test]
    fn a_call_that_is_not_repeatable_goes_once() {
        assert!(!resend(true, false, false, 1));
    }

    #[test]
    fn a_timeout_or_an_answer_does_not_resend() {
        assert!(!resend(true, true, true, 1));
        assert!(!resend(false, false, true, 1));
    }

    proptest! {
        #[test]
        fn a_call_goes_twice_at_most(
            broke in any::<bool>(),
            timed_out in any::<bool>(),
            repeatable in any::<bool>(),
            sent in any::<u32>(),
        ) {
            let again = resend(broke, timed_out, repeatable, sent);
            if again {
                prop_assert_eq!(sent, 1);
                prop_assert!(broke && repeatable && !timed_out);
            }
        }
    }
}
