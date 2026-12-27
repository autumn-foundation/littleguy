//! The real-work gate kernel (ADR `skill-cases-come-from-real-work`):
//! whether a gain of a skill holds on cases from real messages.
//!
//! The function mirrors `littleguy-core/src/real_gate.rs`. The body between
//! the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// The verdict of the skill gate over every case.
#[derive(PartialEq, Eq)]
pub enum Verdict {
    Unmeasured,
    NoGain,
    Gain,
}

/// What the two gates say together.
#[derive(PartialEq, Eq)]
pub enum Judged {
    Unmeasured,
    NoGain,
    Author,
    Real,
}

/// Whether the result is a gain.
pub open spec fn gains(judged: Judged) -> bool {
    judged == Judged::Author || judged == Judged::Real
}

// mirror: crates/littleguy-core/src/real_gate.rs judged
pub fn judged(all: Verdict, cases: u32, mean_ok: bool, telling: bool) -> (r: Judged)
    ensures
        // A real gain has three session cases, a mean that holds and a case
        // that tells the arms apart. Nothing else is real.
        r == Judged::Real <==> (all == Verdict::Gain && cases >= 3 && mean_ok && telling),
        // No other verdict turns into a gain.
        gains(r) ==> all == Verdict::Gain,
        // Each other verdict stays as it is.
        all == Verdict::Unmeasured <==> r == Judged::Unmeasured,
        all == Verdict::NoGain ==> r == Judged::NoGain,
        // Three session cases with a loss are never a gain.
        cases >= 3 && !mean_ok ==> !gains(r),
        // Fewer than three never take a gain away.
        all == Verdict::Gain && cases < 3 ==> r == Judged::Author,
{
    // mirror-begin judged
    match all {
        Verdict::Unmeasured => Judged::Unmeasured,
        Verdict::NoGain => Judged::NoGain,
        Verdict::Gain => {
            if cases < 3 {
                Judged::Author
            } else if !mean_ok {
                Judged::NoGain
            } else if telling {
                Judged::Real
            } else {
                Judged::Author
            }
        }
    }
    // mirror-end judged
}

} // verus!
