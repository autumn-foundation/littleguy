//! The spend kernel of the plan blocks (ADR `the-harness-fits-the-model`,
//! issue 326). The blocks of a request never take the room of the save
//! hint, and the engine keeps at least half of its cap.
//!
//! Each function mirrors `littleguy-core/src/op_plan.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::arithmetic::div_mod::{lemma_fundamental_div_mod, lemma_mod_pos_bound};
use vstd::prelude::*;

verus! {

/// The share of the request cap for the blocks, in percent.
pub const BUDGET_PERCENT: u64 = 5;

/// The room of the save hint. The Rust source counts it from the hint
/// text: 4220 bytes today. The test `verus_mirror` checks this copy.
pub const SAVE_HINT_ROOM: u64 = 4220;

/// The block share of `cap`.
pub open spec fn share_of(cap: int) -> int {
    cap / 100 * 5 + cap % 100 * 5 / 100
}

/// The bytes of `budget` that only a save hint may take.
pub open spec fn held(budget: int) -> int {
    if budget < SAVE_HINT_ROOM {
        budget
    } else {
        SAVE_HINT_ROOM as int
    }
}

// mirror: crates/littleguy-core/src/op_plan.rs share
pub fn share(cap: u64) -> (r: u64)
    ensures
        r == share_of(cap as int),
        // The share is never more than half of the cap.
        r <= cap / 2,
{
    proof {
        lemma_fundamental_div_mod(cap as int, 100);
        lemma_mod_pos_bound(cap as int, 100);
        let q = cap as int / 100;
        let m = cap as int % 100;
        assert(m * 5 / 100 <= 4) by (nonlinear_arith)
            requires
                0 <= m < 100,
        ;
        assert(m < 20 ==> m * 5 / 100 == 0) by (nonlinear_arith)
            requires
                0 <= m < 100,
        ;
        assert(cap as int == 100 * q + m);
        assert(q * 5 + m * 5 / 100 <= (100 * q + m) / 2) by (nonlinear_arith)
            requires
                0 <= q,
                0 <= m < 100,
                m * 5 / 100 <= 4,
                m < 20 ==> m * 5 / 100 == 0,
        ;
    }
    // mirror-begin share
    cap / 100 * BUDGET_PERCENT + cap % 100 * BUDGET_PERCENT / 100
    // mirror-end share
}

// mirror: crates/littleguy-core/src/op_plan.rs budget
pub fn budget(cap: u64) -> (r: u64)
    ensures
        // The engine keeps at least half of the cap.
        r <= cap / 2,
        // The budget is the share, with the hint room when it fits.
        r == share_of(cap as int) || r == share_of(cap as int) + SAVE_HINT_ROOM,
        share_of(cap as int) + SAVE_HINT_ROOM <= cap / 2 ==> r == share_of(cap as int)
            + SAVE_HINT_ROOM,
        // With the hint room, the blocks keep the whole share.
        r == share_of(cap as int) + SAVE_HINT_ROOM ==> r - held(r as int) == share_of(
            cap as int,
        ),
{
    // mirror-begin budget
    let share = share(cap);
    if SAVE_HINT_ROOM <= cap / 2 - share {
        share + SAVE_HINT_ROOM
    } else {
        share
    }
    // mirror-end budget
}

// mirror: crates/littleguy-core/src/op_plan.rs block_room
pub fn block_room(budget: u64) -> (r: u64)
    ensures
        // The blocks leave the hint room free, or all of a smaller budget.
        r == budget - held(budget as int),
{
    // mirror-begin block_room
    budget.saturating_sub(SAVE_HINT_ROOM)
    // mirror-end block_room
}

// mirror: crates/littleguy-core/src/op_plan.rs fits
pub fn fits(spent: u64, len: u64, room: u64) -> (r: bool)
    ensures
        // A text fits exactly when the sum stays in the room. The sum is
        // an integer here, so the check never overflows.
        r <==> spent + len <= room,
{
    // mirror-begin fits
    spent <= room && len <= room - spent
    // mirror-end fits
}

// mirror: crates/littleguy-core/src/op_plan.rs take
pub fn take(spent: u64, len: u64, budget: u64, hint: bool) -> (r: Option<u64>)
    ensures
        // A take adds exactly the text, and never passes the budget.
        r is Some ==> r.unwrap() == spent + len && r.unwrap() <= budget,
        // A block never takes the hint room. So a spend that starts in
        // the block room stays in it after each block.
        (!hint && r is Some) ==> r.unwrap() <= budget - held(budget as int),
        // After the blocks, a hint that fits in the hint room always fits.
        (hint && spent <= budget - held(budget as int) && len <= held(budget as int)) ==> r
            == Some((spent + len) as u64),
{
    // mirror-begin take
    let room = if hint { budget } else { block_room(budget) };
    if fits(spent, len, room) {
        Some(spent + len)
    } else {
        None
    }
    // mirror-end take
}

} // verus!
