//! The call answer kernel (ADR `research-keys-hold-what-they-keep`): which
//! call of one round a tool result answers.
//!
//! A round is one assistant message with its calls, and the results that
//! follow it. A provider can give two calls the same id (issue #149). So
//! the kernel does not find a call by its id alone. The k-th result with
//! an id answers the k-th call with that id. The caller gives each
//! distinct id of the round one number.
//!
//! `formal/verus/src/call_answer.rs` proves that a result answers only a
//! call with its id, and that two results never answer the same call. Each
//! body between the mirror markers matches the proof. `verus_mirror` fails
//! when they drift.

/// How many of the first `end` ids of `ids` are `id`. The caller keeps
/// `end` at or below the length of `ids`.
#[must_use]
pub fn count_before(ids: &[u64], id: u64, end: usize) -> usize {
    // mirror-begin count_before
    if end == 0 {
        0
    } else if ids[end - 1] == id {
        count_before(ids, id, end - 1) + 1
    } else {
        count_before(ids, id, end - 1)
    }
    // mirror-end count_before
}

/// The index of the id after the first `n` ids that equal `id`, from
/// `from` on, or `None` when fewer come.
#[must_use]
pub fn nth_from(ids: &[u64], id: u64, n: usize, from: usize) -> Option<usize> {
    // mirror-begin nth_from
    if from >= ids.len() {
        None
    } else if ids[from] == id {
        if n == 0 {
            Some(from)
        } else {
            nth_from(ids, id, n - 1, from + 1)
        }
    } else {
        nth_from(ids, id, n, from + 1)
    }
    // mirror-end nth_from
}

/// The index of the call in `calls` that the result `at` of `results`
/// answers, or `None` when it answers no call. The caller keeps `at`
/// below the length of `results`.
#[must_use]
pub fn answered(calls: &[u64], results: &[u64], at: usize) -> Option<usize> {
    // mirror-begin answered
    let id = results[at];
    nth_from(calls, id, count_before(results, id, at), 0)
    // mirror-end answered
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn distinct_ids_answer_their_own_calls() {
        let calls = [0, 1, 2];
        let results = [2, 0, 1];
        let found: Vec<_> = (0..3).map(|at| answered(&calls, &results, at)).collect();
        assert_eq!(found, [Some(2), Some(0), Some(1)]);
    }

    #[test]
    fn one_id_twice_answers_in_order() {
        let calls = [0, 0];
        let results = [0, 0];
        assert_eq!(answered(&calls, &results, 0), Some(0));
        assert_eq!(answered(&calls, &results, 1), Some(1));
    }

    #[test]
    fn a_result_past_the_calls_answers_nothing() {
        assert_eq!(answered(&[0], &[0, 0], 1), None);
        assert_eq!(answered(&[], &[3], 0), None);
        assert_eq!(answered(&[1], &[0], 0), None);
    }

    proptest! {
        /// A result answers a call with its id, and no call has two
        /// results.
        #[test]
        fn each_call_has_at_most_one_result(
            calls in proptest::collection::vec(0_u64..3, 0..10),
            results in proptest::collection::vec(0_u64..3, 0..10),
        ) {
            let mut seen = std::collections::BTreeSet::new();
            for at in 0..results.len() {
                if let Some(k) = answered(&calls, &results, at) {
                    prop_assert_eq!(calls[k], results[at]);
                    prop_assert!(seen.insert(k));
                }
            }
        }
    }
}
