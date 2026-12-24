//! The window start kernel (ADR `a-smaller-window-binds-the-next-call`):
//! where the history of a request starts, so that it fits the `window`.
//!
//! Each function mirrors `littleguy-core/src/window_start.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// The places rise, and each is inside a history of `len` messages.
pub open spec fn rising(places: Seq<usize>, len: int) -> bool {
    &&& forall|k: int| 0 <= k < places.len() ==> #[trigger] places[k] < len
    &&& forall|j: int, k: int|
        0 <= j < k < places.len() ==> #[trigger] places[j] < #[trigger] places[k]
}

// mirror: crates/littleguy-core/src/window_start.rs first_kept
pub fn first_kept(places: &[usize], len: usize, window: usize) -> (r: usize)
    requires
        rising(places@, len as int),
    ensures
        // The start is in the history.
        r <= len,
        // A history that fits keeps each message.
        len <= window ==> r == 0,
        // A cut lands only at a place.
        r != 0 ==> places@.contains(r),
        // When a place fits the window, the kept history fits it.
        (exists|k: int| 0 <= k < places@.len() && len - #[trigger] places@[k] <= window) ==> len
            - r <= window,
        // A longer history that fits starts at no place, so no message is
        // dropped without need.
        len > window ==> forall|k: int|
            0 <= k < places@.len() && #[trigger] places@[k] < r ==> len - places@[k] > window,
        // When no place fits, the last exchange stays whole.
        len > window && places@.len() > 0 && (forall|k: int|
            0 <= k < places@.len() ==> len - #[trigger] places@[k] > window) ==> r
            == places@.last(),
{
    // mirror-begin first_kept
    if len <= window || places.is_empty() {
        0
    } else {
        first_from(places, 0, len - window)
    }
    // mirror-end first_kept
}

// mirror: crates/littleguy-core/src/window_start.rs first_from
fn first_from(places: &[usize], i: usize, earliest: usize) -> (r: usize)
    requires
        i < places@.len(),
        forall|k: int| 0 <= k < i ==> #[trigger] places@[k] < earliest,
        forall|j: int, k: int|
            0 <= j < k < places@.len() ==> #[trigger] places@[j] < #[trigger] places@[k],
    ensures
        places@.contains(r),
        r >= earliest || r == places@.last(),
        forall|k: int| 0 <= k < places@.len() && #[trigger] places@[k] < r ==> places@[k]
            < earliest,
    decreases places@.len() - i,
{
    // mirror-begin first_from
    if places[i] >= earliest || i + 1 >= places.len() {
        places[i]
    } else {
        first_from(places, i + 1, earliest)
    }
    // mirror-end first_from
}

} // verus!
