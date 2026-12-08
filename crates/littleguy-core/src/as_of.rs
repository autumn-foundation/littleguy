//! The as-of kernel of `recall`: whether the memory held a fact at a time.
//!
//! A fact has the time it was added. When an edit removes it, it also has
//! the time it ended. `memory.db` keeps no time for an entry. So a fact
//! that the move into AletheiaDB wrote is undated: the owner added it at
//! or before the move, and nothing tells when.
//!
//! The rule:
//!
//! - No fact is held at or after its end.
//! - A dated fact is held from its add time.
//! - An undated fact is held at each time before its end. An as-of before
//!   the move does not lose it.
//!
//! `formal/verus/src/as_of.rs` proves the rule. The body between the mirror
//! markers matches the proof. `verus_mirror` fails when they drift.

/// Whether the memory held a fact at `then`.
///
/// `added_ms` is when the fact was added. `ended_ms` is when it ended, if
/// it did. For an `undated` fact, `added_ms` is the latest possible add
/// time, so the rule does not read it. Each time is in epoch milliseconds.
#[must_use]
pub const fn held(then: i64, added_ms: i64, undated: bool, ended_ms: Option<i64>) -> bool {
    // mirror-begin held
    let started = undated || added_ms <= then;
    let open = match ended_ms {
        Some(end) => end > then,
        None => true,
    };
    started && open
    // mirror-end held
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::held;

    #[test]
    fn a_dated_fact_is_held_from_its_add_time_until_its_end() {
        assert!(!held(9, 10, false, Some(20)), "before the add");
        assert!(held(10, 10, false, Some(20)), "at the add");
        assert!(held(19, 10, false, Some(20)), "before the end");
        assert!(!held(20, 10, false, Some(20)), "at the end");
        assert!(held(i64::MAX, 10, false, None), "a live fact stays");
    }

    #[test]
    fn an_undated_fact_is_held_before_its_latest_add_time() {
        assert!(held(0, 10, true, None));
        assert!(held(i64::MIN, 10, true, Some(20)));
        assert!(!held(20, 10, true, Some(20)), "never at its end");
    }

    proptest! {
        #[test]
        fn no_fact_is_held_at_or_after_its_end(
            then in any::<i64>(),
            back in 0..=i64::MAX,
            added in any::<i64>(),
            undated in any::<bool>(),
        ) {
            let end = then.saturating_sub(back);
            prop_assert!(!held(then, added, undated, Some(end)));
        }

        #[test]
        fn a_dated_fact_keeps_the_rule_before_the_fix(
            then in any::<i64>(),
            added in any::<i64>(),
            end in proptest::option::of(any::<i64>()),
        ) {
            let before = added <= then && end.is_none_or(|end| end > then);
            prop_assert_eq!(held(then, added, false, end), before);
        }

        #[test]
        fn the_mark_never_hides_a_fact(
            then in any::<i64>(),
            added in any::<i64>(),
            end in proptest::option::of(any::<i64>()),
        ) {
            if held(then, added, false, end) {
                prop_assert!(held(then, added, true, end));
            }
        }

        #[test]
        fn an_undated_fact_reaches_back(
            then in any::<i64>(),
            back in 0..=i64::MAX,
            added in any::<i64>(),
            end in proptest::option::of(any::<i64>()),
        ) {
            let earlier = then.saturating_sub(back);
            if held(then, added, true, end) {
                prop_assert!(held(earlier, added, true, end));
            }
        }

        #[test]
        fn the_mark_changes_only_the_past(
            then in any::<i64>(),
            back in 0..=i64::MAX,
            end in proptest::option::of(any::<i64>()),
        ) {
            let added = then.saturating_sub(back);
            prop_assert_eq!(held(then, added, true, end), held(then, added, false, end));
        }
    }
}
