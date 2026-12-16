//! The call that a tool result answers (ADR
//! `a-result-answers-a-call-of-its-round`).
//!
//! A provider can use one call id again, in a later round or a later op
//! (issues #139, #149, #260). So a map from a call id to a call can give
//! the wrong call. A result answers a call of its own round: the calls of
//! the last assistant message before it. The engine answers the calls of a
//! round in call order. So a result answers the first call of its round
//! that has its id and has no result yet.
//!
//! `formal/verus/src/call_answer.rs` proves [`answered_by`]. Its body
//! between the mirror markers matches the proof. `verus_mirror` fails when
//! they drift.
//!
//! The kernel recurses once for each call of the round. A round holds the
//! calls of one model answer, so the stack stays small.

/// The place in its round of the call that a result answers, or
/// `same.len()` when the result answers no call.
///
/// `same[i]` is true when call `i` of the round has the id of the result.
/// `taken[i]` is true when call `i` has a result already. The search
/// starts at call `from`. Start at 0.
#[must_use]
pub const fn answered_by(same: &[bool], taken: &[bool], from: usize) -> usize {
    // mirror-begin answered_by
    if from >= same.len() || from >= taken.len() {
        same.len()
    } else if same[from] && !taken[from] {
        from
    } else {
        answered_by(same, taken, from + 1)
    }
    // mirror-end answered_by
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn a_result_answers_the_first_open_call_of_its_id() {
        let same = [false, true, true];
        assert_eq!(answered_by(&same, &[false, false, false], 0), 1);
        assert_eq!(answered_by(&same, &[false, true, false], 0), 2);
        assert_eq!(answered_by(&same, &[false, true, true], 0), 3);
    }

    #[test]
    fn an_empty_round_answers_no_call() {
        assert_eq!(answered_by(&[], &[], 0), 0);
    }

    proptest! {
        #[test]
        fn each_call_gets_one_result_at_most(
            round in prop::collection::vec(0u8..3, 0..12),
            results in prop::collection::vec(0u8..3, 0..16),
        ) {
            let mut taken = vec![false; round.len()];
            for id in results {
                let same: Vec<bool> = round.iter().map(|call| *call == id).collect();
                let at = answered_by(&same, &taken, 0);
                // The kernel matches a plain search for the first open call.
                let first = (0..round.len()).find(|&i| same[i] && !taken[i]);
                prop_assert_eq!(first.unwrap_or(round.len()), at);
                if at < round.len() {
                    prop_assert!(!taken[at]);
                    taken[at] = true;
                }
            }
        }
    }
}
