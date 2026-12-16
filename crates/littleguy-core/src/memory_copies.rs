//! Which entry a memory edit takes out (ADR `memory-makes-room`).
//!
//! A block can hold two copies of one text (a twin). An edit that takes
//! out one copy leaves the other in the block. So this module compares the
//! count of copies, not only whether the text is there (issue 229).

/// The count of copies of `entry` in `entries`.
#[must_use]
pub fn copies<T: PartialEq>(entries: &[T], entry: &T) -> usize {
    entries.iter().filter(|held| *held == entry).count()
}

/// The place in `before` of the first entry that has fewer copies in
/// `after`. `None` when no entry leaves.
#[must_use]
pub fn taken<T: PartialEq>(before: &[T], after: &[T]) -> Option<usize> {
    before
        .iter()
        .position(|entry| copies(after, entry) < copies(before, entry))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use proptest::prelude::*;

    use super::*;

    /// The count of each entry of `entries`, for an oracle that does not
    /// use [`copies`].
    fn tally(entries: &[u8]) -> BTreeMap<u8, usize> {
        let mut counts = BTreeMap::new();
        for entry in entries {
            *counts.entry(*entry).or_default() += 1;
        }
        counts
    }

    #[test]
    fn a_remove_takes_its_entry() {
        assert_eq!(taken(&["a", "b"], &["a"]), Some(1));
        assert_eq!(taken(&["a", "b"], &["a", "b"]), None);
        assert_eq!(taken::<&str>(&[], &[]), None);
    }

    #[test]
    fn a_replace_takes_the_old_text() {
        assert_eq!(taken(&["a", "b"], &["c", "b"]), Some(0));
        assert_eq!(taken(&["a"], &["a"]), None, "the same text");
    }

    #[test]
    fn a_twin_that_leaves_is_taken() {
        assert_eq!(taken(&["b", "b"], &["b"]), Some(0));
        assert_eq!(taken(&["a", "b", "b"], &["a", "c", "b"]), Some(1));
        assert_eq!(copies(&["b", "a", "b"], &"b"), 2);
    }

    #[test]
    fn a_replace_into_a_twin_takes_the_old_text() {
        assert_eq!(taken(&["a", "b"], &["b", "b"]), Some(0));
    }

    #[test]
    fn a_new_twin_takes_nothing() {
        assert_eq!(taken(&["b"], &["b", "b"]), None);
    }

    proptest! {
        #[test]
        fn a_remove_always_takes_a_copy_of_its_entry(
            before in prop::collection::vec(0u8..4, 1..8),
            at in any::<prop::sample::Index>(),
        ) {
            let at = at.index(before.len());
            let mut after = before.clone();
            let gone = after.remove(at);
            let found = taken(&before, &after);
            prop_assert_eq!(found.map(|place| before[place]), Some(gone));
        }

        #[test]
        fn nothing_is_taken_when_each_count_holds(
            before in prop::collection::vec(0u8..4, 0..8),
            more in prop::collection::vec(0u8..4, 0..4),
        ) {
            let mut after = before.clone();
            after.extend(more);
            after.reverse();
            prop_assert_eq!(taken(&before, &after), None);
        }

        #[test]
        fn taken_names_the_first_entry_with_fewer_copies(
            before in prop::collection::vec(0u8..4, 0..8),
            after in prop::collection::vec(0u8..4, 0..8),
        ) {
            let (was, now) = (tally(&before), tally(&after));
            let fewer = |entry: &u8| now.get(entry).copied().unwrap_or(0) < was[entry];
            let first = before.iter().position(fewer);
            prop_assert_eq!(taken(&before, &after), first);
            for entry in &before {
                prop_assert_eq!(copies(&before, entry), was[entry]);
            }
        }
    }
}
