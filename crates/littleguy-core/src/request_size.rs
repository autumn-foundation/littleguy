//! The request size kernel (issue #305): which request line the daemon
//! takes on its socket.
//!
//! A request line has a limit of [`MAX_REQUEST_BYTES`]. An editor answer
//! can hold a whole file or a long output. So an `editor_answer` of the
//! owner has the larger limit [`MAX_ANSWER_BYTES`]. Other callers and
//! other requests keep the small limit.
//!
//! - `owner`: the caller is the owner, who may send an editor answer.
//! - `answer`: the line reads as an `editor_answer`.
//!
//! `formal/verus/src/request_size.rs` proves these rules. The bodies
//! between the mirror markers match the proof.

/// The largest request line, in bytes, with its newline.
pub const MAX_REQUEST_BYTES: usize = 64 * 1024;

/// The largest `editor_answer` line of the owner, in bytes, with its
/// newline.
pub const MAX_ANSWER_BYTES: usize = 8 * 1024 * 1024;

/// The longest line, in bytes, that the daemon reads whole from a caller.
#[must_use]
pub const fn read_limit(owner: bool) -> usize {
    // mirror-begin read_limit
    if owner {
        MAX_ANSWER_BYTES
    } else {
        MAX_REQUEST_BYTES
    }
    // mirror-end read_limit
}

/// Whether a line of `len` bytes passes.
#[must_use]
pub const fn admits(len: usize, owner: bool, answer: bool) -> bool {
    // mirror-begin admits
    len <= MAX_REQUEST_BYTES || (owner && answer && len <= MAX_ANSWER_BYTES)
    // mirror-end admits
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn a_line_at_the_small_limit_always_passes() {
        for (owner, answer) in [(false, false), (false, true), (true, false), (true, true)] {
            assert!(admits(MAX_REQUEST_BYTES, owner, answer));
            assert!(admits(0, owner, answer));
        }
    }

    #[test]
    fn only_an_answer_of_the_owner_passes_above_the_small_limit() {
        let above = MAX_REQUEST_BYTES + 1;
        assert!(admits(above, true, true));
        assert!(!admits(above, true, false));
        assert!(!admits(above, false, true));
        assert!(!admits(above, false, false));
    }

    #[test]
    fn no_line_passes_above_the_answer_limit() {
        assert!(admits(MAX_ANSWER_BYTES, true, true));
        assert!(!admits(MAX_ANSWER_BYTES + 1, true, true));
        assert!(!admits(usize::MAX, true, true));
    }

    #[test]
    fn only_the_owner_gets_the_large_read_limit() {
        assert_eq!(read_limit(true), MAX_ANSWER_BYTES);
        assert_eq!(read_limit(false), MAX_REQUEST_BYTES);
    }

    proptest! {
        /// A line that passes fits the read limit. Above 64 KiB, only an
        /// answer of the owner passes.
        #[test]
        fn a_line_that_passes_fits_its_read_limit(
            len in 0..=MAX_ANSWER_BYTES + 2,
            owner: bool,
            answer: bool,
        ) {
            if admits(len, owner, answer) {
                prop_assert!(len <= read_limit(owner));
            }
            if len > MAX_REQUEST_BYTES && admits(len, owner, answer) {
                prop_assert!(owner && answer);
            }
        }
    }
}
