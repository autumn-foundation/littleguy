//! The metaskill gate kernel (ADR `a-metaskill-writes-the-skill`): whether
//! an edit of one section of the metaskill fixed more than it broke.
//!
//! Each function mirrors `littleguy-core/src/metaskill_gate.rs`. The bodies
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

/// What one case says of an edit.
#[derive(PartialEq, Eq)]
pub enum Mark {
    Fixed,
    Broken,
    Held,
}

/// The mean `a / an` is above the mean `b / bn` by more than `m`, as
/// rationals: `a / an - b / bn > m`, times `an * bn`.
pub open spec fn above(a: int, an: int, b: int, bn: int, m: int) -> bool {
    an > 0 && bn > 0 && a * bn > b * an + m * an * bn
}

/// No case is above by a margin both ways: the two means cannot each
/// pass the other.
pub proof fn lemma_not_both(a: int, an: int, b: int, bn: int, m: int)
    requires
        m >= 0,
    ensures
        !(above(a, an, b, bn, m) && above(b, bn, a, an, m)),
{
    if above(a, an, b, bn, m) && above(b, bn, a, an, m) {
        assert(m * an * bn >= 0) by (nonlinear_arith)
            requires m >= 0, an > 0, bn > 0;
        assert(m * bn * an == m * an * bn) by (nonlinear_arith);
        assert(a * bn > b * an);
        assert(b * an > a * bn);
    }
}

// mirror: crates/littleguy-core/src/metaskill_gate.rs above_by
pub fn above_by(a_sum: u64, a_n: u32, b_sum: u64, b_n: u32, margin: u32) -> (r: bool)
    ensures
        r <==> above(a_sum as int, a_n as int, b_sum as int, b_n as int, margin as int),
{
    proof {
        // Each product fits in u128: a sum is under 2^64, a count and the
        // margin under 2^32.
        assert((a_sum as int) * (b_n as int) <= 0x1_0000_0000_0000_0000_0000_0000int)
            by (nonlinear_arith)
            requires a_sum <= u64::MAX, b_n <= u32::MAX;
        assert((b_sum as int) * (a_n as int) <= 0x1_0000_0000_0000_0000_0000_0000int)
            by (nonlinear_arith)
            requires b_sum <= u64::MAX, a_n <= u32::MAX;
        assert((margin as int) * (a_n as int) <= 0x1_0000_0000_0000_0000int)
            by (nonlinear_arith)
            requires margin <= u32::MAX, a_n <= u32::MAX;
        assert((margin as int) * (a_n as int) * (b_n as int) <= 0x1_0000_0000_0000_0000_0000_0000int)
            by (nonlinear_arith)
            requires (margin as int) * (a_n as int) <= 0x1_0000_0000_0000_0000int, b_n <= u32::MAX,
                (margin as int) * (a_n as int) >= 0;
        assert((margin as int) * (a_n as int) >= 0) by (nonlinear_arith);
    }
    // mirror-begin above_by
    a_n > 0
        && b_n > 0
        && (a_sum as u128) * (b_n as u128)
            > (b_sum as u128) * (a_n as u128) + (margin as u128) * (a_n as u128) * (b_n as u128)
    // mirror-end above_by
}

// mirror: crates/littleguy-core/src/metaskill_gate.rs mark
pub fn mark(with_sum: u64, with_n: u32, without_sum: u64, without_n: u32, margin: u32) -> (r: Mark)
    ensures
        // Fixed is exactly a `with` mean above by more than the margin.
        r == Mark::Fixed <==> above(with_sum as int, with_n as int, without_sum as int, without_n as int, margin as int),
        // Broken is exactly a `with` mean below by more than the margin.
        r == Mark::Broken <==> above(without_sum as int, without_n as int, with_sum as int, with_n as int, margin as int),
{
    proof {
        lemma_not_both(with_sum as int, with_n as int, without_sum as int, without_n as int, margin as int);
    }
    // mirror-begin mark
    if above_by(with_sum, with_n, without_sum, without_n, margin) {
        Mark::Fixed
    } else if above_by(without_sum, without_n, with_sum, with_n, margin) {
        Mark::Broken
    } else {
        Mark::Held
    }
    // mirror-end mark
}

// mirror: crates/littleguy-core/src/metaskill_gate.rs ratio_holds
pub fn ratio_holds(fixed: u32, broken: u32) -> (r: bool)
    ensures
        r <==> (fixed >= 1 && fixed as int > 2 * broken as int),
{
    // mirror-begin ratio_holds
    fixed >= 1 && (fixed as u64) > 2 * (broken as u64)
    // mirror-end ratio_holds
}

// mirror: crates/littleguy-core/src/metaskill_gate.rs verdict
pub fn verdict(measured: bool, fixed: u32, broken: u32) -> (r: Verdict)
    ensures
        // Too few trials is never a gain or a loss.
        !measured ==> r == Verdict::Unmeasured,
        // A gain means a measured edit that fixed more than twice as many
        // cases as it broke, and at least one. Nothing else is a gain.
        r == Verdict::Gain <==> (measured && fixed >= 1 && fixed as int > 2 * broken as int),
        // A measured edit that misses the ratio is no gain.
        measured && !(fixed >= 1 && fixed as int > 2 * broken as int) ==> r == Verdict::NoGain,
{
    // mirror-begin verdict
    if !measured {
        Verdict::Unmeasured
    } else if ratio_holds(fixed, broken) {
        Verdict::Gain
    } else {
        Verdict::NoGain
    }
    // mirror-end verdict
}

} // verus!
