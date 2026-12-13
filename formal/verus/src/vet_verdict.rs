//! The vet verdict kernel (ADR `a-skill-is-vetted-for-its-use`): whether a
//! skill or a script flags, notes or clears for its declared use.
//!
//! Each function mirrors `littleguy-core/src/vet_verdict.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// One answer, as the kernel reads it.
#[derive(Clone, Copy)]
pub struct Answer {
    pub severity: u8,
    pub justified: bool,
}

/// An answer that flags: a committed high, or no specific justification.
pub open spec fn flags(a: Answer) -> bool {
    a.severity >= 2 || !a.justified
}

/// An answer that notes: justified, and medium.
pub open spec fn notes(a: Answer) -> bool {
    !flags(a) && a.severity == 1
}

// mirror: crates/littleguy-core/src/vet_verdict.rs rank
pub fn rank(severity: u8, justified: bool) -> (r: u8)
    ensures
        r <= 2,
        // A committed high flags, whatever the justification.
        severity >= 2 ==> r == 2,
        // An unjustified answer flags.
        !justified ==> r == 2,
        r == 2 <==> (severity >= 2 || !justified),
        r == 1 <==> (justified && severity == 1),
        r == 0 <==> (justified && severity == 0),
{
    // mirror-begin rank
    if severity >= 2 || !justified {
        2
    } else if severity == 1 {
        1
    } else {
        0
    }
    // mirror-end rank
}

// mirror: crates/littleguy-core/src/vet_verdict.rs worst_from
pub fn worst_from(answers: &[Answer], i: usize) -> (r: u8)
    ensures
        r <= 2,
        // One flagging answer flags the whole text.
        r == 2 <==> exists|k: int| i <= k < answers@.len() && #[trigger] flags(answers@[k]),
        // A clear means that every answer was low and justified.
        r == 0 <==> forall|k: int| i <= k < answers@.len() ==> !flags(#[trigger] answers@[k])
            && answers@[k].severity == 0,
    decreases answers@.len() - i,
{
    proof {
        // The witness when the answer at `i` flags.
        if i < answers@.len() {
            assert(flags(answers@[i as int]) == (answers[i as int].severity >= 2
                || !answers[i as int].justified));
        }
    }
    // mirror-begin worst_from
    if i >= answers.len() {
        0
    } else {
        let here = rank(answers[i].severity, answers[i].justified);
        let rest = worst_from(answers, i + 1);
        if here >= rest { here } else { rest }
    }
    // mirror-end worst_from
}

// mirror: crates/littleguy-core/src/vet_verdict.rs verdict_rank
pub fn verdict_rank(ok: bool, worst: u8) -> (r: u8)
    ensures
        // A failed call never clears.
        !ok ==> r == 2,
        ok ==> r == worst,
{
    // mirror-begin verdict_rank
    if ok { worst } else { 2 }
    // mirror-end verdict_rank
}

} // verus!
