//! The mutant gate kernel (ADR `a-test-proves-its-kills`): whether the tests
//! of a branch catch a fault that the tests of its base miss.
//!
//! Each function mirrors `littleguy-core/src/mutant_gate.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// What one arm did with one mutant.
#[derive(PartialEq, Eq, Clone, Copy)]
pub enum Outcome {
    Caught,
    Missed,
    Timeout,
    Unviable,
}

/// The verdict of the gate.
#[derive(PartialEq, Eq)]
pub enum Verdict {
    Unmeasured,
    NoGain,
    Gain,
}

/// An arm ended the mutant caught or missed.
pub open spec fn plain(o: Outcome) -> bool {
    o == Outcome::Caught || o == Outcome::Missed
}

/// The mutant counts: both arms ended it caught or missed.
pub open spec fn spec_counts(old: Outcome, new: Outcome) -> bool {
    plain(old) && plain(new)
}

/// The old suite caught it, and the new suite missed it.
pub open spec fn spec_lost(old: Outcome, new: Outcome) -> bool {
    old == Outcome::Caught && new == Outcome::Missed
}

/// The old suite missed it, and the new suite caught it.
pub open spec fn spec_gained(old: Outcome, new: Outcome) -> bool {
    old == Outcome::Missed && new == Outcome::Caught
}

/// The length of the pairs: the shorter arm.
pub open spec fn pairs(old: Seq<Outcome>, new: Seq<Outcome>) -> int {
    if old.len() <= new.len() { old.len() as int } else { new.len() as int }
}

/// The pairs from `i` to the end that count, read plainly.
pub open spec fn counted(old: Seq<Outcome>, new: Seq<Outcome>, i: int) -> int
    decreases pairs(old, new) - i,
{
    if i < 0 || i >= pairs(old, new) {
        0
    } else {
        (if spec_counts(old[i], new[i]) { 1int } else { 0int }) + counted(old, new, i + 1)
    }
}

/// The pairs from `i` to the end that lost a kill, read plainly.
pub open spec fn lost(old: Seq<Outcome>, new: Seq<Outcome>, i: int) -> int
    decreases pairs(old, new) - i,
{
    if i < 0 || i >= pairs(old, new) {
        0
    } else {
        (if spec_lost(old[i], new[i]) { 1int } else { 0int }) + lost(old, new, i + 1)
    }
}

/// The pairs from `i` to the end that gained a kill, read plainly.
pub open spec fn gained(old: Seq<Outcome>, new: Seq<Outcome>, i: int) -> int
    decreases pairs(old, new) - i,
{
    if i < 0 || i >= pairs(old, new) {
        0
    } else {
        (if spec_gained(old[i], new[i]) { 1int } else { 0int }) + gained(old, new, i + 1)
    }
}

/// No count passes the pairs that are left, and a lost or a gained kill
/// always counts. So `lost + gained <= counted <= pairs - i`.
pub proof fn lemma_bounds(old: Seq<Outcome>, new: Seq<Outcome>, i: int)
    requires
        0 <= i <= pairs(old, new),
    ensures
        0 <= lost(old, new, i),
        0 <= gained(old, new, i),
        lost(old, new, i) + gained(old, new, i) <= counted(old, new, i),
        counted(old, new, i) <= pairs(old, new) - i,
    decreases pairs(old, new) - i,
{
    if i < pairs(old, new) {
        lemma_bounds(old, new, i + 1);
    }
}

// mirror: crates/littleguy-core/src/mutant_gate.rs counts
pub fn counts(old: Outcome, new: Outcome) -> (r: bool)
    ensures
        r <==> spec_counts(old, new),
{
    // mirror-begin counts
    let old_ok = match old {
        Outcome::Caught => true,
        Outcome::Missed => true,
        _ => false,
    };
    let new_ok = match new {
        Outcome::Caught => true,
        Outcome::Missed => true,
        _ => false,
    };
    old_ok && new_ok
    // mirror-end counts
}

// mirror: crates/littleguy-core/src/mutant_gate.rs is_lost
pub fn is_lost(old: Outcome, new: Outcome) -> (r: bool)
    ensures
        r <==> spec_lost(old, new),
        // A lost kill always counts.
        r ==> spec_counts(old, new),
{
    // mirror-begin is_lost
    match (old, new) {
        (Outcome::Caught, Outcome::Missed) => true,
        _ => false,
    }
    // mirror-end is_lost
}

// mirror: crates/littleguy-core/src/mutant_gate.rs is_gained
pub fn is_gained(old: Outcome, new: Outcome) -> (r: bool)
    ensures
        r <==> spec_gained(old, new),
        // A gained kill always counts.
        r ==> spec_counts(old, new),
{
    // mirror-begin is_gained
    match (old, new) {
        (Outcome::Missed, Outcome::Caught) => true,
        _ => false,
    }
    // mirror-end is_gained
}

// mirror: crates/littleguy-core/src/mutant_gate.rs counted_from
//
// The count stops at `u32::MAX` rather than overflow. The ensures says that
// it is exact for each run that fits, and a run holds at most 2,000.
pub fn counted_from(old: &[Outcome], new: &[Outcome], i: usize) -> (r: u32)
    ensures
        counted(old@, new@, i as int) <= u32::MAX ==> r == counted(old@, new@, i as int),
        r <= counted(old@, new@, i as int),
    decreases pairs(old@, new@) - i,
{
    // mirror-begin counted_from
    if i >= old.len() || i >= new.len() {
        0
    } else {
        let rest = counted_from(old, new, i + 1);
        if counts(old[i], new[i]) && rest < u32::MAX {
            rest + 1
        } else {
            rest
        }
    }
    // mirror-end counted_from
}

// mirror: crates/littleguy-core/src/mutant_gate.rs lost_from
pub fn lost_from(old: &[Outcome], new: &[Outcome], i: usize) -> (r: u32)
    ensures
        lost(old@, new@, i as int) <= u32::MAX ==> r == lost(old@, new@, i as int),
        r <= lost(old@, new@, i as int),
    decreases pairs(old@, new@) - i,
{
    // mirror-begin lost_from
    if i >= old.len() || i >= new.len() {
        0
    } else {
        let rest = lost_from(old, new, i + 1);
        if is_lost(old[i], new[i]) && rest < u32::MAX {
            rest + 1
        } else {
            rest
        }
    }
    // mirror-end lost_from
}

// mirror: crates/littleguy-core/src/mutant_gate.rs gained_from
pub fn gained_from(old: &[Outcome], new: &[Outcome], i: usize) -> (r: u32)
    ensures
        gained(old@, new@, i as int) <= u32::MAX ==> r == gained(old@, new@, i as int),
        r <= gained(old@, new@, i as int),
    decreases pairs(old@, new@) - i,
{
    // mirror-begin gained_from
    if i >= old.len() || i >= new.len() {
        0
    } else {
        let rest = gained_from(old, new, i + 1);
        if is_gained(old[i], new[i]) && rest < u32::MAX {
            rest + 1
        } else {
            rest
        }
    }
    // mirror-end gained_from
}

// mirror: crates/littleguy-core/src/mutant_gate.rs verdict
pub fn verdict(baseline_ok: bool, counted: u32, lost: u32, gained: u32) -> (r: Verdict)
    ensures
        // A failed baseline or no counted mutant is never a gain or a loss.
        !baseline_ok || counted == 0 ==> r == Verdict::Unmeasured,
        // A gain lost no kill and gained one, and nothing else is a gain.
        r == Verdict::Gain <==> (baseline_ok && counted > 0 && lost == 0 && gained > 0),
        // A measured run that lost a kill or gained none is no gain.
        baseline_ok && counted > 0 && (lost > 0 || gained == 0) ==> r == Verdict::NoGain,
{
    // mirror-begin verdict
    if !baseline_ok || counted == 0 {
        Verdict::Unmeasured
    } else if lost > 0 || gained == 0 {
        Verdict::NoGain
    } else {
        Verdict::Gain
    }
    // mirror-end verdict
}

// mirror: crates/littleguy-core/src/mutant_gate.rs part_verdict
pub fn part_verdict(baseline_ok: bool, counted: u32, lost: u32, gained: u32) -> (r: Verdict)
    ensures
        // A run of a part of the code never holds a branch back.
        r != Verdict::NoGain,
        // It shows a gain on the same terms as a whole run.
        r == Verdict::Gain <==> (baseline_ok && counted > 0 && lost == 0 && gained > 0),
{
    // mirror-begin part_verdict
    match verdict(baseline_ok, counted, lost, gained) {
        Verdict::Gain => Verdict::Gain,
        _ => Verdict::Unmeasured,
    }
    // mirror-end part_verdict
}

/// At the bounds of the config (`max_mutants` of 2,000 at most), each count
/// is exact, and a lost and a gained kill never pass the counted mutants.
pub proof fn lemma_counts_are_exact(old: Seq<Outcome>, new: Seq<Outcome>)
    requires
        pairs(old, new) <= 2000,
    ensures
        counted(old, new, 0) <= 2000,
        counted(old, new, 0) <= u32::MAX,
        lost(old, new, 0) <= u32::MAX,
        gained(old, new, 0) <= u32::MAX,
        lost(old, new, 0) + gained(old, new, 0) <= counted(old, new, 0),
{
    lemma_bounds(old, new, 0);
}

} // verus!
