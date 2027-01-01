//! The reflex kernel (ADR `a-reflex-answers-a-move`): when a reflex
//! speaks, and when the two arms say that it changes nothing.
//!
//! Each function mirrors `littleguy-core/src/reflex_verdict.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

pub const MIN_ARM: u64 = 20;
pub const MAX_ARM: u64 = 1_000_000;
pub const MAX_TEXTS: u32 = 3;

#[derive(Clone, Copy)]
pub struct Arms {
    pub shown: u64,
    pub shown_did: u64,
    pub held: u64,
    pub held_did: u64,
}

#[derive(Clone, Copy)]
pub enum Verdict {
    Measuring,
    Works,
    Quiet,
}

#[derive(Clone, Copy)]
pub enum Switch {
    Off,
    On,
    Kept,
}

#[derive(Clone, Copy)]
pub enum Act {
    Speak,
    Hold,
    Rest,
}

/// The counts that a verdict reads.
pub open spec fn sound(arms: Arms) -> bool {
    &&& MIN_ARM <= arms.shown <= MAX_ARM
    &&& MIN_ARM <= arms.held <= MAX_ARM
    &&& arms.shown_did <= arms.shown
    &&& arms.held_did <= arms.held
}

/// The share with the text is 10 points or more above the share without
/// it: `shown_did / shown - held_did / held >= 1 / 10`, times
/// `10 * shown * held`.
pub open spec fn lifted(arms: Arms) -> bool {
    10 * (arms.shown_did * arms.held) >= 10 * (arms.held_did * arms.shown) + arms.shown * arms.held
}

// mirror: crates/littleguy-core/src/reflex_verdict.rs lifts
pub fn lifts(shown: u64, shown_did: u64, held: u64, held_did: u64) -> (r: bool)
    requires
        shown <= MAX_ARM,
        held <= MAX_ARM,
        shown_did <= shown,
        held_did <= held,
    ensures
        r == lifted(Arms { shown, shown_did, held, held_did }),
{
    // No product passes a `u64`.
    assert(shown_did * held <= 1_000_000 * 1_000_000) by (nonlinear_arith)
        requires shown_did <= 1_000_000, held <= 1_000_000;
    assert(held_did * shown <= 1_000_000 * 1_000_000) by (nonlinear_arith)
        requires held_did <= 1_000_000, shown <= 1_000_000;
    assert(shown * held <= 1_000_000 * 1_000_000) by (nonlinear_arith)
        requires shown <= 1_000_000, held <= 1_000_000;
    // mirror-begin lifts
    10 * (shown_did * held) >= 10 * (held_did * shown) + shown * held
    // mirror-end lifts
}

// mirror: crates/littleguy-core/src/reflex_verdict.rs verdict
pub fn verdict(arms: Arms) -> (r: Verdict)
    ensures
        // A verdict needs enough ops in both arms, and counts that can be
        // right. Without them the reflex is still measured.
        r is Measuring <==> !sound(arms),
        // It works exactly when the share rises by 10 points or more.
        r is Works <==> sound(arms) && lifted(arms),
        r is Quiet <==> sound(arms) && !lifted(arms),
{
    // mirror-begin verdict
    if arms.shown < MIN_ARM
        || arms.held < MIN_ARM
        || arms.shown > MAX_ARM
        || arms.held > MAX_ARM
        || arms.shown_did > arms.shown
        || arms.held_did > arms.held
    {
        Verdict::Measuring
    } else if lifts(arms.shown, arms.shown_did, arms.held, arms.held_did) {
        Verdict::Works
    } else {
        Verdict::Quiet
    }
    // mirror-end verdict
}

/// A text that does not make the expected thing more frequent never works.
pub proof fn lemma_no_rise_never_works(arms: Arms)
    requires
        sound(arms),
        arms.shown_did * arms.held <= arms.held_did * arms.shown,
    ensures
        !lifted(arms),
{
    assert(arms.shown * arms.held > 0) by (nonlinear_arith)
        requires arms.shown >= 20, arms.held >= 20;
}

// mirror: crates/littleguy-core/src/reflex_verdict.rs held_back
pub fn held_back(hash: u64, hold_out: u64) -> (r: bool)
    ensures
        // Zero holds nothing back.
        hold_out == 0 ==> !r,
        hold_out > 0 ==> r == (hash % hold_out == 0),
{
    // mirror-begin held_back
    if hold_out == 0 {
        false
    } else {
        let rest = hash % hold_out;
        rest == 0
    }
    // mirror-end held_back
}

/// What a reflex does with a match.
pub open spec fn acts(switch: Switch, verdict: Verdict, held: bool, said: bool, texts: u32) -> Act {
    if switch is Off || said || texts >= MAX_TEXTS || (verdict is Quiet && !(switch is Kept)) {
        Act::Rest
    } else if held {
        Act::Hold
    } else {
        Act::Speak
    }
}

// mirror: crates/littleguy-core/src/reflex_verdict.rs act
pub fn act(switch: Switch, verdict: Verdict, held: bool, said: bool, texts: u32) -> (r: Act)
    ensures
        r == acts(switch, verdict, held, said, texts),
        // A reflex that is off, or that spoke of the subject, is silent.
        switch is Off || said ==> r is Rest,
        // A quiet reflex is silent unless the owner keeps it.
        verdict is Quiet && !(switch is Kept) ==> r is Rest,
        // An op never gets more than three texts, and a held op stops at the
        // same number. So both arms do the same work.
        texts >= MAX_TEXTS ==> r is Rest,
        // The held arm never sees the text.
        held ==> !(r is Speak),
        // A reflex that the owner keeps never stops because of a verdict.
        switch is Kept && !held && !said && texts < MAX_TEXTS ==> r is Speak,
{
    // mirror-begin act
    if matches!(switch, Switch::Off)
        || said
        || texts >= MAX_TEXTS
        || (matches!(verdict, Verdict::Quiet) && !matches!(switch, Switch::Kept))
    {
        Act::Rest
    } else if held {
        Act::Hold
    } else {
        Act::Speak
    }
    // mirror-end act
}

// mirror: crates/littleguy-core/src/reflex_verdict.rs needs_verdict
pub fn needs_verdict(switch: Switch, texts: u32) -> (r: bool)
    ensures
        // Without it, each verdict gives the same act. So a caller can skip
        // the count of the log.
        !r ==> forall|one: Verdict, other: Verdict, held: bool, said: bool|
            acts(switch, one, held, said, texts) == acts(switch, other, held, said, texts),
        // With it, the verdict decides whether the reflex speaks.
        r ==> acts(switch, Verdict::Quiet, false, false, texts) is Rest && acts(
            switch,
            Verdict::Works,
            false,
            false,
            texts,
        ) is Speak,
{
    // mirror-begin needs_verdict
    matches!(switch, Switch::On) && texts < MAX_TEXTS
    // mirror-end needs_verdict
}

} // verus!
