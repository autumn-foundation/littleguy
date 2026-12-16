//! The spend kernel of the plan blocks (ADR `the-harness-fits-the-model`,
//! issue 326): the blocks of a request leave the save hint room free.
//!
//! Each function mirrors `littleguy-core/src/op_plan.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// The room of the save hint. The Rust source counts it from the hint
/// text: 4220 bytes today. Each proof here holds for any value.
pub const SAVE_HINT_ROOM: u64 = 4220;

/// The bytes of `budget` that only a save hint may take.
pub open spec fn held(budget: int) -> int {
    if budget < SAVE_HINT_ROOM {
        budget
    } else {
        SAVE_HINT_ROOM as int
    }
}

// mirror: crates/littleguy-core/src/op_plan.rs block_room
pub fn block_room(budget: u64) -> (r: u64)
    ensures
        // The blocks never take more than the budget.
        r <= budget,
        // The blocks leave the hint room free, or all of a smaller budget.
        budget - r == held(budget as int),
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

/// After blocks that took only from the block room, a hint of at most the
/// held room fits in the budget.
proof fn lemma_the_hint_fits(budget: u64, spent: u64, len: u64)
    requires
        spent + held(budget as int) <= budget,
        len <= held(budget as int),
    ensures
        spent + len <= budget,
{
}

/// A block that fits keeps the spent bytes in the block room. So no
/// sequence of blocks takes the hint room.
proof fn lemma_blocks_stay_in_their_room(budget: u64, spent: u64, len: u64, room: u64)
    requires
        room + held(budget as int) == budget,
        spent + len <= room,
    ensures
        spent + len + held(budget as int) <= budget,
{
}

} // verus!
