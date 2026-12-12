//! The prompt gate kernel (ADR `a-prompt-edit-proves-itself`): whether a
//! prompt edit beat the prompt that runs now, on held-out cases.
//!
//! Each function mirrors `littleguy-core/src/prompt_gate.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// The verdict of the gate.
#[derive(PartialEq, Eq)]
pub enum Verdict {
    Unmeasured,
    NoGain,
    Trim,
    Gain,
}

/// The candidate mean `c / cn` is above the base mean `b / bn` by more than
/// `m`, as rationals.
pub open spec fn above(c: int, cn: int, b: int, bn: int, m: int) -> bool {
    cn > 0 && bn > 0 && c * bn > (b + m * bn) * cn
}

/// The candidate mean `c / cn` is below the base mean `b / bn` by more than
/// `m`, as rationals.
pub open spec fn below(c: int, cn: int, b: int, bn: int, m: int) -> bool {
    cn > 0 && bn > 0 && (c + m * cn) * bn < b * cn
}

// mirror: crates/littleguy-core/src/prompt_gate.rs fixed
pub fn fixed(c_sum: u64, c_n: u32, b_sum: u64, b_n: u32, margin: u32) -> (r: bool)
    ensures
        r <==> above(c_sum as int, c_n as int, b_sum as int, b_n as int, margin as int),
{
    proof {
        assert((c_sum as int) * (b_n as int) <= u64::MAX as int * u32::MAX as int)
            by (nonlinear_arith);
        assert((margin as int) * (b_n as int) <= u32::MAX as int * u32::MAX as int)
            by (nonlinear_arith);
        assert(((b_sum as int) + (margin as int) * (b_n as int)) * (c_n as int)
            <= (u64::MAX as int + u32::MAX as int * u32::MAX as int) * u32::MAX as int)
            by (nonlinear_arith)
            requires
                (margin as int) * (b_n as int) <= u32::MAX as int * u32::MAX as int,
                b_sum <= u64::MAX,
                c_n <= u32::MAX;
    }
    // mirror-begin fixed
    c_n > 0
        && b_n > 0
        && (c_sum as u128) * (b_n as u128)
            > ((b_sum as u128) + (margin as u128) * (b_n as u128)) * (c_n as u128)
    // mirror-end fixed
}

// mirror: crates/littleguy-core/src/prompt_gate.rs broken
pub fn broken(c_sum: u64, c_n: u32, b_sum: u64, b_n: u32, margin: u32) -> (r: bool)
    ensures
        r <==> below(c_sum as int, c_n as int, b_sum as int, b_n as int, margin as int),
{
    proof {
        assert((b_sum as int) * (c_n as int) <= u64::MAX as int * u32::MAX as int)
            by (nonlinear_arith);
        assert((margin as int) * (c_n as int) <= u32::MAX as int * u32::MAX as int)
            by (nonlinear_arith);
        assert(((c_sum as int) + (margin as int) * (c_n as int)) * (b_n as int)
            <= (u64::MAX as int + u32::MAX as int * u32::MAX as int) * u32::MAX as int)
            by (nonlinear_arith)
            requires
                (margin as int) * (c_n as int) <= u32::MAX as int * u32::MAX as int,
                c_sum <= u64::MAX,
                b_n <= u32::MAX;
    }
    // mirror-begin broken
    c_n > 0
        && b_n > 0
        && ((c_sum as u128) + (margin as u128) * (c_n as u128)) * (b_n as u128)
            < (b_sum as u128) * (c_n as u128)
    // mirror-end broken
}

/// A case is never both fixed and broken.
pub proof fn lemma_not_both(c: int, cn: int, b: int, bn: int, m: int)
    requires
        m >= 0,
    ensures
        !(above(c, cn, b, bn, m) && below(c, cn, b, bn, m)),
{
    if cn > 0 && bn > 0 {
        assert(!(c * bn > (b + m * bn) * cn && (c + m * cn) * bn < b * cn)) by (nonlinear_arith)
            requires
                cn > 0,
                bn > 0,
                m >= 0;
    }
}

// mirror: crates/littleguy-core/src/prompt_gate.rs shorter
pub fn shorter(candidate: u64, base: u64) -> (r: bool)
    ensures
        r <==> (candidate as int) * 10 <= (base as int) * 9,
{
    // mirror-begin shorter
    (candidate as u128) * 10 <= (base as u128) * 9
    // mirror-end shorter
}

// mirror: crates/littleguy-core/src/prompt_gate.rs passes_screen
pub fn passes_screen(c_sum: u64, c_n: u64, b_sum: u64, b_n: u64, shorter: bool) -> (r: bool)
    ensures
        r <==> (c_n > 0 && b_n > 0 && ((c_sum as int) * (b_n as int) > (b_sum as int) * (c_n as int)
            || (shorter && (c_sum as int) * (b_n as int) == (b_sum as int) * (c_n as int)))),
{
    proof {
        assert((c_sum as int) * (b_n as int) <= u64::MAX as int * u64::MAX as int)
            by (nonlinear_arith);
        assert((b_sum as int) * (c_n as int) <= u64::MAX as int * u64::MAX as int)
            by (nonlinear_arith);
    }
    // mirror-begin passes_screen
    c_n > 0
        && b_n > 0
        && ((c_sum as u128) * (b_n as u128) > (b_sum as u128) * (c_n as u128)
            || (shorter && (c_sum as u128) * (b_n as u128) == (b_sum as u128) * (c_n as u128)))
    // mirror-end passes_screen
}

// mirror: crates/littleguy-core/src/prompt_gate.rs verdict
pub fn verdict(measured: bool, fixed: u32, broken: u32, shorter: bool) -> (r: Verdict)
    ensures
        // Too few trials is never a gain, a trim or a loss.
        !measured ==> r == Verdict::Unmeasured,
        // A gain is exactly a measured edit with the ratio.
        r == Verdict::Gain <==> (measured && fixed > 0 && fixed as int > 2 * broken as int),
        // A trim broke no case and cut the prompt.
        r == Verdict::Trim ==> (measured && broken == 0 && shorter),
        // A trim is never a gain in disguise.
        r == Verdict::Trim ==> !(fixed > 0 && fixed as int > 2 * broken as int),
{
    // mirror-begin verdict
    if !measured {
        Verdict::Unmeasured
    } else if fixed > 0 && (fixed as u64) > 2 * (broken as u64) {
        Verdict::Gain
    } else if broken == 0 && shorter {
        Verdict::Trim
    } else {
        Verdict::NoGain
    }
    // mirror-end verdict
}

} // verus!
