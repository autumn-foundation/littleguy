//! The paired statistics of an ablation: an exact sign-flip test, and
//! Benjamini-Hochberg over the comparisons of one run.

use super::float;

/// The exact two-sided p-value of the sum of `differences` when the sign
/// of each one is a coin toss.
///
/// Each difference belongs to one task. With one run per task, a
/// difference is -1, 0 or 1, and the test is the exact `McNemar` test.
/// With `k` runs per task, a difference is the passes under B less the
/// passes under A.
#[must_use]
pub fn sign_flip(differences: &[i64]) -> f64 {
    let sizes: Vec<usize> = differences
        .iter()
        .filter_map(|d| usize::try_from(d.unsigned_abs()).ok())
        .filter(|size| *size > 0)
        .collect();
    if sizes.is_empty() {
        return 1.0;
    }
    // `chance[s]` is the chance that the positive differences sum to `s`.
    // The whole sum is then `2 * s - total`.
    let total: usize = sizes.iter().sum();
    let mut chance = vec![0.0_f64; total + 1];
    chance[0] = 1.0;
    let mut reach = 0;
    for size in sizes {
        reach += size;
        for s in (0..=reach).rev() {
            let with = if s >= size { chance[s - size] } else { 0.0 };
            chance[s] = f64::midpoint(chance[s], with);
        }
    }
    let seen = differences.iter().sum::<i64>().unsigned_abs();
    let tail: f64 = chance
        .iter()
        .enumerate()
        .filter(|(s, _)| (2 * s).abs_diff(total) as u64 >= seen)
        .map(|(_, chance)| chance)
        .sum();
    tail.min(1.0)
}

/// The exact two-sided Wilcoxon signed-rank p-value of `differences`.
///
/// The cost of a task has a long tail, so one task could decide a test of
/// the mean. The ranks bound the weight of each task. Ties share the mean
/// of their ranks. Each rank is doubled, so a shared rank stays whole.
#[must_use]
pub fn signed_rank(differences: &[f64]) -> f64 {
    let mut known: Vec<f64> = differences
        .iter()
        .copied()
        .filter(|d| d.is_finite() && *d != 0.0)
        .collect();
    known.sort_by(|a, b| a.abs().total_cmp(&b.abs()));
    let mut ranks = Vec::with_capacity(known.len());
    let mut start = 0;
    for tie in known.chunk_by(|a, b| a.abs().total_cmp(&b.abs()).is_eq()) {
        // Twice the mean of the ranks `start + 1` to `start + tie.len()`.
        let doubled = i64::try_from(2 * start + tie.len() + 1).unwrap_or(i64::MAX);
        ranks.extend(
            tie.iter()
                .map(|d| if *d < 0.0 { -doubled } else { doubled }),
        );
        start += tie.len();
    }
    sign_flip(&ranks)
}

/// The Benjamini-Hochberg adjusted values of `p`, in the order of `p`.
#[must_use]
pub fn benjamini_hochberg(p: &[f64]) -> Vec<f64> {
    let m = p.len();
    let mut order: Vec<usize> = (0..m).collect();
    order.sort_by(|&a, &b| p[a].total_cmp(&p[b]));
    let mut q = vec![0.0; m];
    let mut running = 1.0_f64;
    for (rank, &at) in order.iter().enumerate().rev() {
        let adjusted = (p[at] * float(m) / float(rank + 1)).min(1.0);
        running = running.min(adjusted);
        q[at] = running;
    }
    q
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `a` tasks that pass only under A and `b` only under B.
    fn discordant(a: usize, b: usize) -> f64 {
        let mut differences = vec![-1; a];
        differences.extend(vec![1; b]);
        sign_flip(&differences)
    }

    #[test]
    fn one_run_per_task_is_the_exact_mcnemar_test() {
        assert!((discordant(0, 0) - 1.0).abs() < 1e-12);
        // Two discordant pairs both one way: 2 * (1/4) = 0.5.
        assert!((discordant(2, 0) - 0.5).abs() < 1e-12);
        // Ten one way and none the other: 2 / 1024.
        assert!((discordant(0, 10) - 2.0 / 1024.0).abs() < 1e-12);
        // 1 against 9 of 10: 2 * (1 + 10) / 1024.
        assert!((discordant(1, 9) - 22.0 / 1024.0).abs() < 1e-12);
        // A balanced split is 1.
        assert!((discordant(5, 5) - 1.0).abs() < 1e-12);
        assert!((discordant(3, 7) - discordant(7, 3)).abs() < 1e-12);
        // A large count stays finite, past the range of 2^-n.
        assert!((discordant(600, 600) - 1.0).abs() < 1e-9);
        assert!(discordant(600, 601) > 0.9);
        let lopsided = discordant(700, 500);
        assert!(lopsided > 0.0 && lopsided < 1e-6);
    }

    #[test]
    fn a_task_with_no_difference_changes_nothing() {
        let with = sign_flip(&[2, 1, 0, 0, 3]);
        assert!((with - sign_flip(&[2, 1, 3])).abs() < 1e-12);
        // All three one way: only +++ and --- reach 6.
        assert!((with - 0.25).abs() < 1e-12);
    }

    #[test]
    fn the_signed_rank_test_matches_known_values() {
        assert!((signed_rank(&[]) - 1.0).abs() < 1e-12);
        // Five one way: 2 / 32.
        assert!((signed_rank(&[0.1, 0.2, 0.3, 0.4, 9.0]) - 0.0625).abs() < 1e-12);
        // W- = 1 of n = 5: the sums 0 and 1 of 32, on both sides.
        assert!((signed_rank(&[-0.1, 0.2, 0.3, 0.4, 0.5]) - 0.125).abs() < 1e-12);
        // Ties share a rank: 1.5 and 1.5 against each other cancel.
        assert!((signed_rank(&[0.5, -0.5]) - 1.0).abs() < 1e-12);
        // An unknown value drops.
        assert!((signed_rank(&[f64::NAN, 0.1, 0.2]) - 0.5).abs() < 1e-12);
    }

    #[test]
    fn benjamini_hochberg_adjusts_in_the_input_order() {
        let q = benjamini_hochberg(&[0.04, 0.01, 0.03]);
        // Sorted: 0.01 * 3/1, 0.03 * 3/2, 0.04 * 3/3, made monotone.
        let want = [0.04, 0.03, 0.04];
        for (got, want) in q.iter().zip(want) {
            assert!((got - want).abs() < 1e-12, "{q:?}");
        }
        assert_eq!(benjamini_hochberg(&[]), Vec::<f64>::new());
        assert!((benjamini_hochberg(&[0.9])[0] - 0.9).abs() < 1e-12);
    }
}
