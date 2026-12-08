//! The run kernel of a memory edit key: which run wrote a fact.
//!
//! Each function mirrors `littleguy-core/src/run_key.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.
//!
//! A tool call key is `<run>:<step>:<call>`: the run is not empty, the step
//! is one or more decimal digits, and the call is not empty and holds no
//! `:`. The kernel finds the run of each such key, and of no other key.

use vstd::prelude::*;

verus! {

/// `b` is a decimal digit.
pub open spec fn digit(b: u8) -> bool {
    48 <= b && b <= 57
}

/// No byte of `p` from `from` to `to` is `:`.
pub open spec fn colon_free(p: Seq<u8>, from: int, to: int) -> bool {
    forall|i: int| from <= i < to ==> #[trigger] p[i] != 58
}

/// Each byte of `p` from `from` to `to` is a digit.
pub open spec fn digits(p: Seq<u8>, from: int, to: int) -> bool {
    forall|i: int| from <= i < to ==> #[trigger] digit(p[i])
}

/// `p` is a tool call key whose run has `n` bytes, and whose step ends at
/// `c`.
pub open spec fn shape_at(p: Seq<u8>, n: int, c: int) -> bool {
    0 < n && n + 1 < c && c + 1 < p.len()
        && p[n] == 58 && p[c] == 58
        && digits(p, n + 1, c)
        && colon_free(p, c + 1, p.len() as int)
}

/// `p` is a tool call key whose run has `n` bytes.
pub open spec fn shape(p: Seq<u8>, n: int) -> bool {
    exists|c: int| shape_at(p, n, c)
}

// mirror: crates/littleguy-core/src/run_key.rs colon_before
fn colon_before(p: &[u8], end: usize) -> (r: usize)
    requires
        end <= p@.len(),
    ensures
        r == p@.len() ==> colon_free(p@, 0, end as int),
        r != p@.len() ==> r < end && p@[r as int] == 58 && colon_free(p@, r + 1, end as int),
    decreases end,
{
    // mirror-begin colon_before
    if end == 0 {
        p.len()
    } else if p[end - 1] == 58 {
        end - 1
    } else {
        colon_before(p, end - 1)
    }
    // mirror-end colon_before
}

// mirror: crates/littleguy-core/src/run_key.rs all_digits
fn all_digits(p: &[u8], from: usize, to: usize) -> (r: bool)
    requires
        to <= p@.len(),
    ensures
        r <==> digits(p@, from as int, to as int),
    decreases to - from,
{
    let r =
    // mirror-begin all_digits
    from >= to || (48 <= p[from] && p[from] <= 57 && all_digits(p, from + 1, to))
    // mirror-end all_digits
    ;
    proof {
        if from < to {
            if r {
                assert forall|i: int| from <= i < to implies #[trigger] digit(p@[i]) by {
                    if i == from as int {
                        assert(digit(p@[from as int]));
                    } else {
                        assert(digits(p@, from + 1, to as int));
                    }
                }
            } else if digit(p@[from as int]) {
                assert(!digits(p@, from + 1, to as int));
                let j = choose|j: int| from + 1 <= j < to && !#[trigger] digit(p@[j]);
                assert(!digit(p@[j]));
            } else {
                assert(!digit(p@[from as int]));
            }
        }
    }
    r
}

/// A digit is never `:`.
proof fn lemma_digits_are_colon_free(p: Seq<u8>, from: int, to: int)
    requires
        digits(p, from, to),
    ensures
        colon_free(p, from, to),
{
    assert forall|i: int| from <= i < to implies #[trigger] p[i] != 58 by {
        assert(digit(p[i]));
    }
}

/// In a key of the shape, `c` is the last `:` and `n` the one before it.
proof fn lemma_the_shape_is_one(p: Seq<u8>, n: int, c: int, n2: int, c2: int)
    requires
        shape_at(p, n, c),
        shape_at(p, n2, c2),
    ensures
        n == n2 && c == c2,
{
    lemma_digits_are_colon_free(p, n + 1, c);
    lemma_digits_are_colon_free(p, n2 + 1, c2);
    if c < c2 {
        assert(p[c2] == 58);
        assert(p[c2] != 58);
    } else if c2 < c {
        assert(p[c] == 58);
        assert(p[c] != 58);
    }
    if n < n2 {
        assert(p[n2] == 58);
        assert(p[n2] != 58);
    } else if n2 < n {
        assert(p[n] == 58);
        assert(p[n] != 58);
    }
}

// mirror: crates/littleguy-core/src/run_key.rs run_at
fn run_at(p: &[u8], call: usize, step: usize) -> (r: usize)
    requires
        call == p@.len() ==> colon_free(p@, 0, p@.len() as int),
        call != p@.len() ==> call < p@.len() && p@[call as int] == 58
            && colon_free(p@, call + 1, p@.len() as int),
        call <= p@.len(),
        step == p@.len() ==> colon_free(p@, 0, call as int),
        step != p@.len() ==> step < call && p@[step as int] == 58
            && colon_free(p@, step + 1, call as int),
    ensures
        r != 0 ==> shape(p@, r as int),
        r == 0 ==> (forall|n: int| !#[trigger] shape(p@, n)),
{
    let r =
    // mirror-begin run_at
    if call >= p.len()
        || call + 1 == p.len()
        || step >= call
        || step == 0
        || step + 1 == call
        || !all_digits(p, step + 1, call)
    {
        0
    } else {
        step
    }
    // mirror-end run_at
    ;
    proof {
        let s = p@;
        if r != 0 {
            assert(shape_at(s, r as int, call as int));
        } else {
            assert forall|n: int| !#[trigger] shape(s, n) by {
                if shape(s, n) {
                    let c = choose|c: int| shape_at(s, n, c);
                    lemma_digits_are_colon_free(s, n + 1, c);
                    // The last colon of the key is `c`.
                    assert(s[c] == 58);
                    assert(call != s.len());
                    if (call as int) < c {
                        assert(s[c] != 58);
                    }
                    if (call as int) > c {
                        assert(s[call as int] != 58);
                    }
                    assert(call as int == c);
                    // The colon before it is `n`.
                    assert(s[n] == 58);
                    assert(step != s.len());
                    if (step as int) < n {
                        assert(s[n] != 58);
                    }
                    if (step as int) > n {
                        assert(s[step as int] != 58);
                    }
                    assert(step as int == n);
                    assert(digits(s, n + 1, c));
                }
            }
        }
    }
    r
}

// mirror: crates/littleguy-core/src/run_key.rs run_len_bytes
pub fn run_len_bytes(p: &[u8]) -> (r: usize)
    ensures
        // A found run has the shape of a tool call key.
        r != 0 ==> shape(p@, r as int),
        // A key of the shape always gives its run.
        r == 0 ==> (forall|n: int| !#[trigger] shape(p@, n)),
        // So the kernel finds exactly the run: no other length has the shape.
        forall|n: int| #[trigger] shape(p@, n) ==> n == r,
{
    let r = {
    // mirror-begin run_len_bytes
    let call = colon_before(p, p.len());
    run_at(p, call, colon_before(p, call))
    // mirror-end run_len_bytes
    };
    proof {
        assert forall|n: int| #[trigger] shape(p@, n) implies n == r by {
            let c = choose|c: int| shape_at(p@, n, c);
            let c2 = choose|c2: int| shape_at(p@, r as int, c2);
            lemma_the_shape_is_one(p@, n, c, r as int, c2);
        }
    }
    r
}

/// A key that the engine builds has the shape, at its run and only there.
/// With the `ensures` of `run_len_bytes`, the kernel gives back the run.
proof fn lemma_a_built_key_gives_its_run(run: Seq<u8>, step: Seq<u8>, call: Seq<u8>)
    requires
        run.len() > 0,
        step.len() > 0,
        call.len() > 0,
        digits(step, 0, step.len() as int),
        colon_free(call, 0, call.len() as int),
    ensures
        shape(run + seq![58u8] + step + seq![58u8] + call, run.len() as int),
        forall|n: int| #[trigger] shape(run + seq![58u8] + step + seq![58u8] + call, n)
            ==> n == run.len(),
{
    let p = run + seq![58u8] + step + seq![58u8] + call;
    let n0 = run.len() as int;
    let c0 = n0 + 1 + step.len();
    assert(p[n0] == 58);
    assert(p[c0] == 58);
    assert forall|i: int| n0 + 1 <= i < c0 implies #[trigger] digit(p[i]) by {
        assert(p[i] == step[i - n0 - 1]);
        assert(digit(step[i - n0 - 1]));
    }
    assert forall|i: int| c0 + 1 <= i < p.len() implies #[trigger] p[i] != 58 by {
        assert(p[i] == call[i - c0 - 1]);
        assert(call[i - c0 - 1] != 58);
    }
    assert(shape_at(p, n0, c0));
    assert forall|n: int| #[trigger] shape(p, n) implies n == n0 by {
        let c = choose|c: int| shape_at(p, n, c);
        lemma_the_shape_is_one(p, n, c, n0, c0);
    }
}

} // verus!
