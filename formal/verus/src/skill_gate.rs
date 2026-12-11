//! The skill gate kernel (ADR `a-skill-proves-its-gain`): whether a drafted
//! skill beat the agent without it.
//!
//! Each function mirrors `littleguy-core/src/skill_gate.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// The verdict of the gate.
#[derive(PartialEq, Eq)]
pub enum Verdict {
    Unmeasured,
    NoGain,
    Gain,
}

/// The sum of `s` from `i` to the end, read plainly.
pub open spec fn total(s: Seq<u32>, i: int) -> int
    decreases s.len() - i,
{
    if i < 0 || i >= s.len() {
        0
    } else {
        s[i] as int + total(s, i + 1)
    }
}

/// A sum of scores that are each at most `cap` is at most `cap` per score.
pub proof fn lemma_total_bound(s: Seq<u32>, i: int, cap: int)
    requires
        0 <= i <= s.len(),
        0 <= cap,
        forall|k: int| 0 <= k < s.len() ==> s[k] <= cap,
    ensures
        0 <= total(s, i) <= cap * (s.len() - i),
    decreases s.len() - i,
{
    if i < s.len() {
        lemma_total_bound(s, i + 1, cap);
        assert(total(s, i) == s[i] as int + total(s, i + 1));
        assert(s[i] <= cap);
        let rest = s.len() - (i + 1);
        assert(cap * (rest + 1) == cap + cap * rest) by (nonlinear_arith);
    } else {
        assert(cap * (s.len() - i) == 0) by (nonlinear_arith)
            requires i == s.len();
    }
}

// mirror: crates/littleguy-core/src/skill_gate.rs score
pub fn score(passed: u32, total: u32, ok: bool) -> (r: u32)
    ensures
        // No trial scores past full.
        r <= 1000,
        // A trial that failed scores nothing.
        !ok ==> r == 0,
        // A trial whose checks all pass scores full.
        ok && total > 0 && passed >= total ==> r == 1000,
        // Otherwise it scores the share, rounded down.
        ok && total > 0 && passed < total ==> r == (passed as int * 1000) / (total as int),
{
    proof {
        if ok && total > 0 && passed < total {
            assert((passed as int * 1000) / (total as int) <= 1000) by (nonlinear_arith)
                requires passed < total, total > 0;
        }
    }
    // mirror-begin score
    if !ok || total == 0 {
        0
    } else if passed >= total {
        1000
    } else {
        ((passed as u64 * 1000) / (total as u64)) as u32
    }
    // mirror-end score
}

// mirror: crates/littleguy-core/src/skill_gate.rs sum_from
//
// The sum saturates at `u64::MAX` rather than overflow. The ensures says
// that it is exact for any slice that fits, which every eval run does: at
// most 20 trials of at most 1000 per case.
pub fn sum_from(scores: &[u32], i: usize) -> (r: u64)
    ensures
        total(scores@, i as int) <= u64::MAX ==> r == total(scores@, i as int),
        r <= total(scores@, i as int) || r == u64::MAX,
    decreases scores@.len() - i,
{
    // mirror-begin sum_from
    if i >= scores.len() {
        0
    } else {
        let rest = sum_from(scores, i + 1);
        let s = scores[i] as u64;
        if rest > u64::MAX - s { u64::MAX } else { rest + s }
    }
    // mirror-end sum_from
}

/// The mean `a / an` is at least the mean `b / bn`, as rationals.
pub open spec fn at_least(a: int, an: int, b: int, bn: int) -> bool {
    an > 0 && bn > 0 && a * bn >= b * an
}

// mirror: crates/littleguy-core/src/skill_gate.rs mean_at_least
pub fn mean_at_least(a_sum: u64, a_n: u64, b_sum: u64, b_n: u64) -> (r: bool)
    ensures
        r <==> at_least(a_sum as int, a_n as int, b_sum as int, b_n as int),
{
    proof {
        assert((a_sum as int) * (b_n as int) <= u64::MAX as int * u64::MAX as int)
            by (nonlinear_arith);
        assert((b_sum as int) * (a_n as int) <= u64::MAX as int * u64::MAX as int)
            by (nonlinear_arith);
    }
    // mirror-begin mean_at_least
    a_n > 0 && b_n > 0 && (a_sum as u128) * (b_n as u128) >= (b_sum as u128) * (a_n as u128)
    // mirror-end mean_at_least
}

/// One `with` score falls at most `margin` below the mean `ws / wn`.
pub open spec fn above_floor(score: int, margin: int, ws: int, wn: int) -> bool {
    wn > 0 && (score + margin) * wn >= ws
}

// mirror: crates/littleguy-core/src/skill_gate.rs within_margin
pub fn within_margin(score: u32, margin: u32, without_sum: u64, without_n: u64) -> (r: bool)
    ensures
        r <==> above_floor(score as int, margin as int, without_sum as int, without_n as int),
{
    proof {
        assert(((score as int) + (margin as int)) * (without_n as int) <= 0x2_0000_0000int
            * u64::MAX as int) by (nonlinear_arith);
    }
    // mirror-begin within_margin
    without_n > 0 && ((score as u128) + (margin as u128)) * (without_n as u128) >= (without_sum as u128)
    // mirror-end within_margin
}

/// Each `with` score from `i` to the end is above the floor.
pub open spec fn holds_from(with: Seq<u32>, i: int, margin: int, ws: int, wn: int) -> bool {
    forall|k: int| i <= k < with.len() ==> #[trigger] above_floor(with[k] as int, margin, ws, wn)
}

// mirror: crates/littleguy-core/src/skill_gate.rs case_holds
pub fn case_holds(with: &[u32], i: usize, margin: u32, without_sum: u64, without_n: u64) -> (r:
    bool)
    ensures
        r <==> holds_from(with@, i as int, margin as int, without_sum as int, without_n as int),
    decreases with@.len() - i,
{
    proof {
        // The witness when the score at `i` falls below the floor.
        if i < with@.len() {
            assert(above_floor(with@[i as int] as int, margin as int, without_sum as int, without_n as int)
                == above_floor(with[i as int] as int, margin as int, without_sum as int, without_n as int));
        }
    }
    // mirror-begin case_holds
    i >= with.len()
        || (within_margin(with[i], margin, without_sum, without_n)
            && case_holds(with, i + 1, margin, without_sum, without_n))
    // mirror-end case_holds
}

// mirror: crates/littleguy-core/src/skill_gate.rs verdict
pub fn verdict(measured: bool, mean_ok: bool, cases_ok: bool) -> (r: Verdict)
    ensures
        // Too few trials is never a gain or a loss.
        !measured ==> r == Verdict::Unmeasured,
        // A gain means that every rule holds, and nothing else is a gain.
        r == Verdict::Gain <==> (measured && mean_ok && cases_ok),
        // A measured skill that breaks a rule is no gain.
        measured && !(mean_ok && cases_ok) ==> r == Verdict::NoGain,
{
    // mirror-begin verdict
    if !measured {
        Verdict::Unmeasured
    } else if mean_ok && cases_ok {
        Verdict::Gain
    } else {
        Verdict::NoGain
    }
    // mirror-end verdict
}

/// At the bounds of the config, a case sum is exact: at most 20 trials of
/// at most 1000 each fit far under `u64::MAX`.
pub proof fn lemma_case_sums_are_exact(s: Seq<u32>)
    requires
        s.len() <= 20,
        forall|k: int| 0 <= k < s.len() ==> s[k] <= 1000,
    ensures
        total(s, 0) <= 20_000,
        total(s, 0) <= u64::MAX,
{
    lemma_total_bound(s, 0, 1000);
    assert(1000 * s.len() <= 20_000) by (nonlinear_arith)
        requires s.len() <= 20;
}

} // verus!
