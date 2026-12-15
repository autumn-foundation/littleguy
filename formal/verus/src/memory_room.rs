//! The room kernel of a memory block (ADR `memory-makes-room`): whether a
//! block needs a clean-up, and how much room a clean-up aims for.
//!
//! Each function mirrors `littleguy-core/src/memory_room.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::arithmetic::mul::lemma_mul_upper_bound;
use vstd::prelude::*;

verus! {

/// The share of its size, in percent, at which a block needs room.
pub const FULL_PERCENT: u64 = 90;

/// The share of its size, in percent, that a clean-up aims for.
pub const TARGET_PERCENT: u64 = 70;

/// The share of the context, in percent, that one block may hold.
pub const CONTEXT_SHARE_PERCENT: u64 = 10;

/// The characters of one token, as an estimate.
pub const CHARS_PER_TOKEN: u64 = 4;

/// A block of `used` characters needs room: it is not empty, and it holds
/// 90% of `limit` or more, or more than a tenth of a known `context`.
pub open spec fn room(used: int, limit: int, context: int) -> bool {
    used > 0 && (used * 100 >= limit * 90 || (context > 0 && used * 100 > context * 10))
}

// mirror: crates/littleguy-core/src/memory_room.rs needs_room
pub fn needs_room(used: u64, limit: u64, context: u64) -> (r: bool)
    ensures
        r <==> room(used as int, limit as int, context as int),
        // An empty block never needs room.
        used == 0 ==> !r,
{
    proof {
        // Each product fits a u128.
        lemma_mul_upper_bound(used as int, u64::MAX as int, 100, 100);
        lemma_mul_upper_bound(limit as int, u64::MAX as int, FULL_PERCENT as int, 100);
        lemma_mul_upper_bound(context as int, u64::MAX as int, CONTEXT_SHARE_PERCENT as int, 100);
        assert(u64::MAX as int * 100 <= u128::MAX as int);
    }
    // mirror-begin needs_room
    used > 0
        && (used as u128 * 100 >= limit as u128 * FULL_PERCENT as u128
            || (context > 0
                && used as u128 * 100 > context as u128 * CONTEXT_SHARE_PERCENT as u128))
    // mirror-end needs_room
}

/// More use never needs less room.
proof fn lemma_room_grows(used: int, more: int, limit: int, context: int)
    requires
        0 <= used <= more,
        0 <= limit,
        0 <= context,
        room(used, limit, context),
    ensures
        room(more, limit, context),
{
    assert(more * 100 >= used * 100) by (nonlinear_arith)
        requires
            used <= more,
    ;
}

// mirror: crates/littleguy-core/src/memory_room.rs context_chars
pub fn context_chars(window_tokens: u64, cap_bytes: u64) -> (r: u64)
    ensures
        // The context never passes the request cap.
        r <= cap_bytes,
        // An unknown window leaves the cap.
        window_tokens == 0 ==> r == cap_bytes,
        // A known window that fits counts four characters for each token.
        window_tokens > 0 && window_tokens * 4 <= cap_bytes ==> r == window_tokens * 4,
{
    // mirror-begin context_chars
    if window_tokens == 0 || window_tokens > u64::MAX / CHARS_PER_TOKEN {
        cap_bytes
    } else {
        let window = window_tokens * CHARS_PER_TOKEN;
        if window < cap_bytes {
            window
        } else {
            cap_bytes
        }
    }
    // mirror-end context_chars
}

// mirror: crates/littleguy-core/src/memory_room.rs target_chars
pub fn target_chars(limit: u64) -> (r: u64)
    ensures
        // A clean-up never aims past the size of the block.
        r <= limit,
        // It aims for 70% of the size, rounded down.
        r as int == (limit as int) * 70 / 100,
{
    proof {
        let q = limit as int / 100;
        let m = limit as int % 100;
        assert(limit as int == 100 * q + m);
        assert(0 <= m < 100);
        assert((100 * q + m) * 70 / 100 == 70 * q + m * 70 / 100) by (nonlinear_arith)
            requires
                0 <= m < 100,
                0 <= q,
        ;
        assert(m * 70 / 100 <= m) by (nonlinear_arith)
            requires
                0 <= m < 100,
        ;
        assert(70 * q <= 100 * q) by (nonlinear_arith)
            requires
                0 <= q,
        ;
    }
    // mirror-begin target_chars
    limit / 100 * TARGET_PERCENT + limit % 100 * TARGET_PERCENT / 100
    // mirror-end target_chars
}

// mirror: crates/littleguy-core/src/memory_room.rs room_target
pub fn room_target(limit: u64, context: u64) -> (r: u64)
    ensures
        // A clean-up never aims past 70% of the size of the block.
        r as int <= (limit as int) * 70 / 100,
        // A block at the target needs no room for a known context.
        context > 0 ==> r as int * 100 <= context as int * 10,
{
    proof {
        let q = context as int / 100;
        let m = context as int % 100;
        assert(context as int == 100 * q + m);
        assert(0 <= m < 100);
        assert(q * 10 <= u64::MAX as int - 9) by (nonlinear_arith)
            requires
                100 * q + m <= u64::MAX as int,
                0 <= q,
                0 <= m,
        ;
        assert(m * 10 / 100 <= 9) by (nonlinear_arith)
            requires
                0 <= m < 100,
        ;
        assert((m * 10 / 100) * 100 <= m * 10) by (nonlinear_arith)
            requires
                0 <= m,
        ;
    }
    // mirror-begin room_target
    let own = target_chars(limit);
    if context == 0 {
        own
    } else {
        let share =
            context / 100 * CONTEXT_SHARE_PERCENT + context % 100 * CONTEXT_SHARE_PERCENT / 100;
        let shared = target_chars(share);
        if shared < own { shared } else { own }
    }
    // mirror-end room_target
}

// mirror: crates/littleguy-core/src/memory_room.rs owner_limit
pub fn owner_limit(stored: u64, configured: u64) -> (r: u64)
    ensures
        // An unknown owner size leaves the stored size.
        configured == 0 ==> r == stored,
        // A known owner size gives the smaller of the two sizes.
        configured > 0 ==> r == if configured < stored { configured } else { stored },
{
    // mirror-begin owner_limit
    if configured > 0 && configured < stored {
        configured
    } else {
        stored
    }
    // mirror-end owner_limit
}

// mirror: crates/littleguy-core/src/memory_room.rs owner_target
pub fn owner_target(stored: u64, configured: u64, context: u64) -> (r: u64)
    ensures
        // A clean-up never aims past the stored size.
        r <= stored,
        // A clean-up never aims past a known owner size.
        configured > 0 ==> r <= configured,
        // A block at the target needs no room for a known context.
        context > 0 ==> r as int * 100 <= context as int * 10,
{
    proof {
        // A target of 70% never passes its size.
        assert forall|x: int| 0 <= x implies #[trigger] (x * 70 / 100) <= x by {
            assert(x * 70 / 100 <= x) by (nonlinear_arith)
                requires
                    0 <= x,
            ;
        }
    }
    // mirror-begin owner_target
    room_target(owner_limit(stored, configured), context)
    // mirror-end owner_target
}

} // verus!
