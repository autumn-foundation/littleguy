//! The rhythm kernel (ADR `the-owner-sees-when-they-write`): when in the
//! week the owner writes, and the hours of each day when they never do.
//!
//! Each function mirrors `littleguy-core/src/rhythm.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

pub const HOURS: usize = 24;

pub const WEEKDAYS: usize = 7;

pub const CELLS: usize = 168;

// mirror: crates/littleguy-core/src/rhythm.rs cell
pub fn cell(weekday: usize, hour: usize) -> (r: usize)
    ensures
        // Each hour of each weekday has a cell of the grid.
        weekday < WEEKDAYS && hour < HOURS ==> r < CELLS,
        weekday < WEEKDAYS && hour < HOURS ==> r == weekday * HOURS + hour,
        // The cell gives back its weekday and its hour, so no two meet.
        weekday < WEEKDAYS && hour < HOURS ==> r / HOURS == weekday && r % HOURS == hour,
        // Bad input has no cell.
        !(weekday < WEEKDAYS && hour < HOURS) ==> r == CELLS,
{
    // mirror-begin cell
    if weekday < WEEKDAYS && hour < HOURS {
        weekday * HOURS + hour
    } else {
        CELLS
    }
    // mirror-end cell
}

/// The run of empty hours from `start` on, at most `left`, as math.
pub open spec fn run(counts: Seq<u64>, start: int, left: int) -> int
    decreases left,
{
    if left <= 0 || start < 0 || start >= counts.len() || counts[start] != 0 {
        0
    } else {
        1 + run(counts, (start + 1) % (HOURS as int), left - 1)
    }
}

/// The next hour, then `j` more, is the hour `start + 1 + j` of the day.
pub proof fn next_hour(start: int, j: int)
    requires
        0 <= start < HOURS,
        0 <= j,
    ensures
        ((start + 1) % (HOURS as int) + j) % (HOURS as int) == (start + 1 + j) % (HOURS as int),
{
    let h = HOURS as int;
    vstd::arithmetic::div_mod::lemma_add_mod_noop(start + 1, j, h);
    vstd::arithmetic::div_mod::lemma_add_mod_noop((start + 1) % h, j, h);
    vstd::arithmetic::div_mod::lemma_mod_twice(start + 1, h);
}

/// A run holds no turn, and a run that stops short stops at a turn.
pub proof fn run_is_quiet(counts: Seq<u64>, start: int, left: int)
    requires
        counts.len() == HOURS,
        0 <= start < HOURS,
        0 <= left <= HOURS,
    ensures
        0 <= run(counts, start, left) <= left,
        forall|i: int|
            0 <= i < run(counts, start, left) ==> #[trigger] counts[(start + i) % (HOURS as int)]
                == 0,
        run(counts, start, left) < left ==> counts[(start + run(counts, start, left)) % (
        HOURS as int)] != 0,
    decreases left,
{
    let h = HOURS as int;
    vstd::arithmetic::div_mod::lemma_small_mod(start as nat, h as nat);
    if left <= 0 || counts[start] != 0 {
    } else {
        let next = (start + 1) % h;
        run_is_quiet(counts, next, left - 1);
        let r = run(counts, start, left);
        assert forall|i: int| 0 <= i < r implies #[trigger] counts[(start + i) % h] == 0 by {
            if i > 0 {
                next_hour(start, i - 1);
                assert(counts[(next + (i - 1)) % h] == 0);
            }
        }
        if r < left {
            next_hour(start, r - 1);
        }
    }
}

// mirror: crates/littleguy-core/src/rhythm.rs run_at
pub fn run_at(counts: &[u64], start: usize, left: usize) -> (r: usize)
    requires
        counts.len() == HOURS,
        start < HOURS,
        left <= HOURS,
    ensures
        r == run(counts@, start as int, left as int),
        r <= left,
        // Each hour of the run holds no turn, across midnight too.
        forall|i: int| 0 <= i < r ==> #[trigger] counts@[(start + i) % (HOURS as int)] == 0,
        // A run that stops short stops at a turn.
        r < left ==> counts@[(start + r) % (HOURS as int)] != 0,
    decreases left,
{
    proof {
        run_is_quiet(counts@, start as int, left as int);
    }
    // mirror-begin run_at
    if left == 0 || start >= counts.len() || counts[start] != 0 {
        0
    } else {
        1 + run_at(counts, (start + 1) % HOURS, left - 1)
    }
    // mirror-end run_at
}

} // verus!
