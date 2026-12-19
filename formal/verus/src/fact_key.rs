//! The key kernel of a memory fact: which fact a newer fact replaces.
//!
//! Each function mirrors `littleguy-core/src/fact_key.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.
//!
//! A fact is `<subject>|<relation>|<object>`: the subject and the relation
//! are not empty and hold no `|`, and the object is not empty. Its key is
//! the text up to the second `|`. The kernel finds the key of each fact,
//! and of no other entry. Two entries have the same key exactly when both
//! are facts, and their keys match with ASCII letters folded.

use vstd::prelude::*;

verus! {

/// No byte of `p` from `from` to `to` is `|`.
pub open spec fn bar_free(p: Seq<u8>, from: int, to: int) -> bool {
    forall|i: int| from <= i < to ==> #[trigger] p[i] != 124
}

/// `p` is a fact whose first `|` is at `a` and whose second `|` is at `b`.
pub open spec fn shape_at(p: Seq<u8>, a: int, b: int) -> bool {
    0 < a && a + 1 < b && b + 1 < p.len()
        && p[a] == 124 && p[b] == 124
        && bar_free(p, 0, a)
        && bar_free(p, a + 1, b)
}

/// `p` is a fact whose key has `n` bytes.
pub open spec fn keyed(p: Seq<u8>, n: int) -> bool {
    exists|a: int| shape_at(p, a, n)
}

/// `b` with an ASCII capital letter folded to lower case.
pub open spec fn fold_spec(b: u8) -> u8 {
    if 65 <= b && b <= 90 { (b + 32) as u8 } else { b }
}

/// The bytes of `p` and `q` from `from` to `to` match with letters folded.
pub open spec fn folded_eq(p: Seq<u8>, q: Seq<u8>, from: int, to: int) -> bool {
    forall|i: int| from <= i < to ==> #[trigger] fold_spec(p[i]) == fold_spec(q[i])
}

/// `p` and `q` are facts with the same key.
pub open spec fn same_spec(p: Seq<u8>, q: Seq<u8>) -> bool {
    exists|n: int| #[trigger] keyed(p, n) && keyed(q, n) && folded_eq(p, q, 0, n)
}

/// The place of the first `|` in `p` at `i` or after it, or `p.len()`.
pub open spec fn first_bar(p: Seq<u8>, i: int) -> int
    decreases p.len() - i,
{
    if i >= p.len() {
        p.len() as int
    } else if p[i] == 124 {
        i
    } else {
        first_bar(p, i + 1)
    }
}

/// `first_bar` finds the first `|`, or none.
proof fn lemma_first_bar(p: Seq<u8>, i: int)
    requires
        0 <= i <= p.len(),
    ensures
        first_bar(p, i) == p.len() ==> bar_free(p, i, p.len() as int),
        first_bar(p, i) != p.len() ==> i <= first_bar(p, i) && first_bar(p, i) < p.len()
            && p[first_bar(p, i)] == 124 && bar_free(p, i, first_bar(p, i)),
    decreases p.len() - i,
{
    if i < p.len() && p[i] != 124 {
        lemma_first_bar(p, i + 1);
        assert forall|j: int| i <= j < first_bar(p, i) implies #[trigger] p[j] != 124 by {
            if j > i {
                assert(bar_free(p, i + 1, first_bar(p, i + 1)) || first_bar(p, i + 1) == p.len());
            }
        }
        if first_bar(p, i) == p.len() {
            assert forall|j: int| i <= j < p.len() implies #[trigger] p[j] != 124 by {
                if j > i {
                    assert(bar_free(p, i + 1, p.len() as int));
                }
            }
        }
    }
}

// mirror: crates/littleguy-core/src/fact_key.rs bar_from
fn bar_from(p: &[u8], i: usize) -> (r: usize)
    requires
        i <= p@.len(),
    ensures
        r == first_bar(p@, i as int),
    decreases p@.len() - i,
{
    // mirror-begin bar_from
    if i >= p.len() {
        p.len()
    } else if p[i] == 124 {
        i
    } else {
        bar_from(p, i + 1)
    }
    // mirror-end bar_from
}

/// A fact has one shape: its first two `|` are at `a` and `b`.
proof fn lemma_one_shape(p: Seq<u8>, a: int, b: int, a2: int, b2: int)
    requires
        shape_at(p, a, b),
        shape_at(p, a2, b2),
    ensures
        a == a2 && b == b2,
{
    if a < a2 {
        assert(p[a] == 124);
        assert(p[a] != 124);
    } else if a2 < a {
        assert(p[a2] == 124);
        assert(p[a2] != 124);
    }
    if b < b2 {
        assert(p[b] == 124);
        assert(p[b] != 124);
    } else if b2 < b {
        assert(p[b2] == 124);
        assert(p[b2] != 124);
    }
}

/// A fact has its key at the first two `|` that `first_bar` finds.
proof fn lemma_shape_is_found(p: Seq<u8>, a: int, b: int)
    requires
        shape_at(p, a, b),
    ensures
        first_bar(p, 0) == a,
        first_bar(p, a + 1) == b,
{
    lemma_first_bar(p, 0);
    let f = first_bar(p, 0);
    if f == p.len() {
        assert(p[a] != 124);
    } else if f < a {
        assert(p[f] != 124);
    } else if a < f {
        assert(p[a] != 124);
    }
    lemma_first_bar(p, a + 1);
    let g = first_bar(p, a + 1);
    if g == p.len() {
        assert(p[b] != 124);
    } else if g < b {
        assert(p[g] != 124);
    } else if b < g {
        assert(p[b] != 124);
    }
}

// mirror: crates/littleguy-core/src/fact_key.rs key_len
fn key_len(p: &[u8]) -> (r: usize)
    ensures
        // A found key is the key of a fact.
        r != 0 ==> keyed(p@, r as int),
        // A fact always gives its key, and no other length is a key.
        forall|n: int| #[trigger] keyed(p@, n) ==> n == r,
{
    let r = {
    // mirror-begin key_len
    let a = bar_from(p, 0);
    if a == 0 || a >= p.len() {
        0
    } else {
        let b = bar_from(p, a + 1);
        if b >= p.len() || b == a + 1 || b + 1 >= p.len() {
            0
        } else {
            b
        }
    }
    // mirror-end key_len
    };
    proof {
        let a = first_bar(p@, 0);
        lemma_first_bar(p@, 0);
        if 0 < a && a < p@.len() {
            lemma_first_bar(p@, a + 1);
        }
        if r != 0 {
            assert(shape_at(p@, a, r as int));
        }
        assert forall|n: int| #[trigger] keyed(p@, n) implies n == r by {
            let a2 = choose|a2: int| shape_at(p@, a2, n);
            lemma_shape_is_found(p@, a2, n);
        }
    }
    r
}

// mirror: crates/littleguy-core/src/fact_key.rs fold
fn fold(b: u8) -> (r: u8)
    ensures
        r == fold_spec(b),
{
    // mirror-begin fold
    if 65 <= b && b <= 90 { b + 32 } else { b }
    // mirror-end fold
}

// mirror: crates/littleguy-core/src/fact_key.rs same_from
fn same_from(p: &[u8], q: &[u8], i: usize, n: usize) -> (r: bool)
    requires
        n <= p@.len(),
        n <= q@.len(),
    ensures
        r <==> folded_eq(p@, q@, i as int, n as int),
    decreases n - i,
{
    let r =
    // mirror-begin same_from
    i >= n || (fold(p[i]) == fold(q[i]) && same_from(p, q, i + 1, n))
    // mirror-end same_from
    ;
    proof {
        if i < n {
            if r {
                assert forall|j: int| i <= j < n implies
                    #[trigger] fold_spec(p@[j]) == fold_spec(q@[j]) by {
                    if j > i {
                        assert(folded_eq(p@, q@, i + 1, n as int));
                    }
                }
            } else if fold_spec(p@[i as int]) == fold_spec(q@[i as int]) {
                assert(!folded_eq(p@, q@, i + 1, n as int));
                let j = choose|j: int| i + 1 <= j < n
                    && !(#[trigger] fold_spec(p@[j]) == fold_spec(q@[j]));
                assert(fold_spec(p@[j]) != fold_spec(q@[j]));
            } else {
                assert(fold_spec(p@[i as int]) != fold_spec(q@[i as int]));
            }
        }
    }
    r
}

// mirror: crates/littleguy-core/src/fact_key.rs same_key
pub fn same_key(p: &[u8], q: &[u8]) -> (r: bool)
    ensures
        r <==> same_spec(p@, q@),
{
    let r = {
    // mirror-begin same_key
    let n = key_len(p);
    n != 0 && key_len(q) == n && same_from(p, q, 0, n)
    // mirror-end same_key
    };
    proof {
        if same_spec(p@, q@) {
            let m = choose|m: int| #[trigger] keyed(p@, m) && keyed(q@, m)
                && folded_eq(p@, q@, 0, m);
            let a = choose|a: int| shape_at(p@, a, m);
            assert(m > 0);
            assert(keyed(p@, m));
            assert(keyed(q@, m));
        }
    }
    r
}

} // verus!
