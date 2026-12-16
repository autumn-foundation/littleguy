//! The size of a rebuilt memory block (issue 239, ADR
//! `a-scope-that-does-not-decode`).
//!
//! A scope whose stored blocks do not decode gets its blocks again from
//! its live facts. Each block takes its configured size, but never less
//! than its entries use. So the rebuild never refuses an entry that it
//! brings back.
//!
//! `formal/verus/src/scope_rebuild.rs` proves the kernel. Each body
//! between the mirror markers matches the proof.

/// The size of a rebuilt block: `size` from the config, or `used` when
/// the entries use more. A block that the config lacks has a `size` of 0.
#[must_use]
pub const fn limit(size: usize, used: usize) -> usize {
    // mirror-begin limit
    if used > size { used } else { size }
    // mirror-end limit
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn a_block_that_fits_keeps_its_size() {
        assert_eq!(limit(2_200, 300), 2_200);
        assert_eq!(limit(300, 300), 300);
    }

    #[test]
    fn a_block_over_its_size_grows_to_its_entries() {
        assert_eq!(limit(100, 300), 300);
        assert_eq!(limit(0, 6), 6);
    }

    proptest! {
        #[test]
        fn a_rebuilt_block_holds_its_entries(size in any::<usize>(), used in any::<usize>()) {
            let got = limit(size, used);
            prop_assert!(got >= used);
            prop_assert!(got >= size);
            prop_assert!(got == used || got == size);
        }
    }
}
