//! The tag end kernel of the HTML scanners (issue 177): where a tag ends.
//!
//! Each function mirrors `littleguy-core/src/tag_end.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

// mirror-begin states
const TAG: u8 = 0;
const GAP: u8 = 1;
const NAME: u8 = 2;
const AFTER: u8 = 3;
const VALUE: u8 = 4;
const BARE: u8 = 5;
const DOUBLE: u8 = 34;
const SINGLE: u8 = 39;
const SLASH: u8 = 47;
const EQUALS: u8 = 61;
const GT: u8 = 62;
// mirror-end states

/// `b` is HTML white space: tab, line feed, form feed, return or space.
spec fn space(b: u8) -> bool {
    b == 9 || b == 10 || b == 12 || b == 13 || b == 32
}

/// `s` is a state inside a quoted value.
spec fn quoted(s: u8) -> bool {
    s == DOUBLE || s == SINGLE
}

/// The state after the byte `b` in the state `state`.
spec fn next(state: u8, b: u8) -> u8 {
    if state == DOUBLE || state == SINGLE {
        if b == state { GAP } else { state }
    } else if state == VALUE {
        if b == DOUBLE || b == SINGLE { b } else if space(b) { VALUE } else { BARE }
    } else if state == BARE {
        if space(b) { GAP } else { BARE }
    } else if space(b) {
        if state == NAME || state == AFTER { AFTER } else { GAP }
    } else if b == SLASH {
        GAP
    } else if b == EQUALS && (state == NAME || state == AFTER) {
        VALUE
    } else if state == TAG {
        TAG
    } else {
        NAME
    }
}

/// The state before the byte at `i`.
spec fn state_at(p: Seq<u8>, i: int) -> u8
    decreases i,
{
    if i <= 0 {
        TAG
    } else {
        next(state_at(p, i - 1), p[i - 1])
    }
}

/// Each `>` before `n` is in a quoted value.
spec fn clear_to(p: Seq<u8>, n: int) -> bool {
    forall|j: int| 0 <= j < n && #[trigger] p[j] == GT ==> quoted(state_at(p, j))
}

/// A quoted value opens at `o` and stays open to the end, and it holds no
/// `>` before `e`.
spec fn open_run(p: Seq<u8>, o: int, e: int) -> bool {
    1 <= o <= e <= p.len() && !quoted(state_at(p, o - 1))
        && (forall|k: int| o <= k <= p.len() ==> quoted(#[trigger] state_at(p, k)))
        && (forall|j: int| o <= j < e ==> #[trigger] p[j] != GT)
}

// mirror: crates/littleguy-core/src/tag_end.rs is_space
fn is_space(b: u8) -> (r: bool)
    ensures
        r == space(b),
{
    // mirror-begin is_space
    b == 9 || b == 10 || b == 12 || b == 13 || b == 32
    // mirror-end is_space
}

// mirror: crates/littleguy-core/src/tag_end.rs step
fn step(state: u8, b: u8) -> (r: u8)
    ensures
        r == next(state, b),
{
    // mirror-begin step
    if state == DOUBLE || state == SINGLE {
        if b == state { GAP } else { state }
    } else if state == VALUE {
        if b == DOUBLE || b == SINGLE { b } else if is_space(b) { VALUE } else { BARE }
    } else if state == BARE {
        if is_space(b) { GAP } else { BARE }
    } else if is_space(b) {
        if state == NAME || state == AFTER { AFTER } else { GAP }
    } else if b == SLASH {
        GAP
    } else if b == EQUALS && (state == NAME || state == AFTER) {
        VALUE
    } else if state == TAG {
        TAG
    } else {
        NAME
    }
    // mirror-end step
}

/// A quote byte after `=` opens a value. Only the same quote closes it,
/// and no other byte opens one.
proof fn lemma_quote_transitions(b: u8)
    ensures
        next(VALUE, DOUBLE) == DOUBLE,
        next(VALUE, SINGLE) == SINGLE,
        next(DOUBLE, DOUBLE) == GAP,
        next(SINGLE, SINGLE) == GAP,
        b != DOUBLE ==> next(DOUBLE, b) == DOUBLE,
        b != SINGLE ==> next(SINGLE, b) == SINGLE,
        b != DOUBLE && b != SINGLE ==> !quoted(next(VALUE, b)),
{
}

/// A quoted value opens only after `=`: the state before it is `VALUE`.
proof fn lemma_quote_opens_after_equals(state: u8, b: u8)
    ensures
        quoted(next(state, b)) && !quoted(state) ==> state == VALUE,
{
}

/// With no `=` in the first `i` bytes, no state up to `i` is `VALUE` or
/// quoted.
proof fn lemma_no_equals_no_quote(p: Seq<u8>, i: int)
    requires
        0 <= i <= p.len(),
        forall|j: int| 0 <= j < i ==> #[trigger] p[j] != EQUALS,
    ensures
        state_at(p, i) != VALUE,
        !quoted(state_at(p, i)),
    decreases i,
{
    if i > 0 {
        lemma_no_equals_no_quote(p, i - 1);
    }
}

/// A tag with no `=` ends at its first `>`, as the scan before issue 177
/// did.
proof fn lemma_no_equals_first_gt(p: Seq<u8>, n: int)
    requires
        0 <= n <= p.len(),
        forall|j: int| 0 <= j < p.len() ==> #[trigger] p[j] != EQUALS,
        clear_to(p, n),
    ensures
        forall|j: int| 0 <= j < n ==> #[trigger] p[j] != GT,
{
    assert forall|j: int| 0 <= j < n implies #[trigger] p[j] != GT by {
        lemma_no_equals_no_quote(p, j);
    }
}

// mirror: crates/littleguy-core/src/tag_end.rs tag_end
fn tag_end(p: &[u8]) -> (r: Option<usize>)
    ensures
        // The end is a `>` of the tag.
        r matches Some(e) ==> e < p@.len() && p@[e as int] == GT,
        // A `>` outside a quoted value ends the tag at the first such `>`.
        r matches Some(e) ==> !quoted(state_at(p@, e as int)) ==> clear_to(p@, e as int),
        // When a quoted value stays open to the end, the tag ends at the
        // first `>` after that value opened.
        r matches Some(e) ==> quoted(state_at(p@, e as int)) ==> clear_to(p@, p@.len() as int)
            && exists|o: int| open_run(p@, o, e as int),
        // No end: each `>` is in a quoted value, and a value that stays
        // open holds no `>`.
        r is None ==> clear_to(p@, p@.len() as int),
        r is None && quoted(state_at(p@, p@.len() as int)) ==> exists|o: int|
            open_run(p@, o, p@.len() as int),
{
    // mirror-begin start
    let mut state = TAG;
    let mut opened = 0;
    let mut first = 0;
    let mut i = 0;
    // mirror-end start
    while i < p.len()
        invariant
            i <= p@.len(),
            first <= i,
            state == state_at(p@, i as int),
            clear_to(p@, i as int),
            quoted(state) ==> 1 <= opened <= i && !quoted(state_at(p@, opened - 1)) && (forall|
                k: int,
            | opened <= k <= i ==> quoted(#[trigger] state_at(p@, k))),
            quoted(state) && first < opened ==> (forall|j: int|
                opened <= j < i ==> #[trigger] p@[j] != GT),
            quoted(state) && first >= opened ==> first < i && p@[first as int] == GT && (forall|
                j: int,
            | opened <= j < first ==> #[trigger] p@[j] != GT),
        decreases p@.len() - i,
    {
        // mirror-begin scan
        let b = p[i];
        let inside = state == DOUBLE || state == SINGLE;
        if b == GT && !inside {
            return Some(i);
        }
        if b == GT && first < opened {
            first = i;
        }
        if state == VALUE {
            opened = i + 1;
        }
        state = step(state, b);
        i += 1;
        // mirror-end scan
        proof {
            lemma_quote_opens_after_equals(state_at(p@, i - 1), b);
            assert(state_at(p@, i as int) == next(state_at(p@, i - 1), p@[i - 1]));
        }
    }
    proof {
        if quoted(state) {
            assert(open_run(p@, opened as int, if first >= opened { first as int } else { p@.len() as int }));
        }
    }
    // mirror-begin tail
    if (state == DOUBLE || state == SINGLE) && first >= opened {
        Some(first)
    } else {
        None
    }
    // mirror-end tail
}

} // verus!
