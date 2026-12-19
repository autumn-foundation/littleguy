//! The entity kernel of the memory graph: the word bounds of a mention,
//! and the score of a hit that the graph reached.
//!
//! Each function mirrors `littleguy-core/src/entity.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.
//!
//! A mention is a match at word bounds: no word byte touches it, and no
//! joiner such as `.` or `-` links it to a word byte. A hit of the graph
//! scores its seed score halved at each hop, then divided by a weight that
//! grows with the degree of the entity. Neither step raises a score.

use vstd::arithmetic::div_mod::lemma_div_is_ordered_by_denominator;
use vstd::arithmetic::power2::{lemma2_to64, lemma_pow2_unfold, pow2};
use vstd::prelude::*;

verus! {

/// `b` is part of a word: an ASCII letter or digit, or a byte outside
/// ASCII.
pub open spec fn word_spec(b: u8) -> bool {
    (48 <= b && b <= 57) || (65 <= b && b <= 90) || (97 <= b && b <= 122) || b >= 128
}

/// `b` joins two words into one token.
pub open spec fn joiner_spec(b: u8) -> bool {
    b == 95 || b == 64 || b == 47 || b == 92 || b == 46 || b == 58 || b == 45
}

/// Nothing links a match that starts at `i` to a word on its left.
pub open spec fn left_free(p: Seq<u8>, i: int) -> bool {
    i == 0 || (!word_spec(p[i - 1]) && !(joiner_spec(p[i - 1]) && i >= 2 && word_spec(
        p[i - 2],
    )))
}

/// Nothing links a match that ends before `j` to a word on its right.
pub open spec fn right_free(p: Seq<u8>, j: int) -> bool {
    j >= p.len() || (!word_spec(p[j]) && !(joiner_spec(p[j]) && j + 1 < p.len() && word_spec(
        p[j + 1],
    )))
}

// mirror: crates/littleguy-core/src/entity.rs word_byte
pub fn word_byte(b: u8) -> (r: bool)
    ensures
        r == word_spec(b),
{
    // mirror-begin word_byte
    (48 <= b && b <= 57) || (65 <= b && b <= 90) || (97 <= b && b <= 122) || b >= 128
    // mirror-end word_byte
}

// mirror: crates/littleguy-core/src/entity.rs joiner
pub fn joiner(b: u8) -> (r: bool)
    ensures
        r == joiner_spec(b),
{
    // mirror-begin joiner
    b == 95 || b == 64 || b == 47 || b == 92 || b == 46 || b == 58 || b == 45
    // mirror-end joiner
}

// mirror: crates/littleguy-core/src/entity.rs at_word
pub fn at_word(p: &[u8], i: usize, n: usize) -> (r: bool)
    requires
        i + n <= p.len(),
        n > 0,
    ensures
        r == (left_free(p@, i as int) && right_free(p@, i + n)),
        // No word byte touches a mention.
        r ==> (i == 0 || !word_spec(p@[i - 1])),
        r ==> (i + n == p.len() || !word_spec(p@[i + n])),
        // No joiner links a mention to a word.
        r && i >= 2 && joiner_spec(p@[i - 1]) ==> !word_spec(p@[i - 2]),
        r && i + n + 1 < p.len() && joiner_spec(p@[i + n]) ==> !word_spec(p@[i + n + 1]),
{
    // mirror-begin at_word
    let left = i == 0
        || (!word_byte(p[i - 1]) && (!joiner(p[i - 1]) || i < 2 || !word_byte(p[i - 2])));
    let j = i + n;
    let right = j >= p.len()
        || (!word_byte(p[j]) && (!joiner(p[j]) || j + 1 >= p.len() || !word_byte(p[j + 1])));
    left && right
    // mirror-end at_word
}

/// The score after `hops` hops.
pub open spec fn hop_spec(seed: u16, hops: u16) -> u16 {
    if hops >= 16 {
        0
    } else {
        seed >> hops
    }
}

// mirror: crates/littleguy-core/src/entity.rs hop_score
pub fn hop_score(seed: u16, hops: u16) -> (r: u16)
    ensures
        r == hop_spec(seed, hops),
        // A hit of the graph never scores above its seed.
        r <= seed,
        // Each hop costs: a seed above zero loses at the first hop.
        seed > 0 && hops > 0 ==> r < seed,
{
    proof {
        assert(hops < 16 ==> seed >> hops <= seed) by (bit_vector);
        assert(0 < hops && hops < 16 && seed > 0 ==> seed >> hops < seed) by (bit_vector);
    }
    // mirror-begin hop_score
    if hops >= 16 { 0 } else { seed >> hops }
    // mirror-end hop_score
}

/// A longer path never scores more.
pub proof fn lemma_more_hops_score_less(seed: u16, a: u16, b: u16)
    requires
        a <= b,
    ensures
        hop_spec(seed, b) <= hop_spec(seed, a),
{
    assert(a <= b && b < 16 ==> seed >> b <= seed >> a) by (bit_vector);
    assert(a < 16 ==> seed >> a >= 0u16) by (bit_vector);
}

/// The bits of `n` after the first.
pub open spec fn log2_spec(n: nat) -> nat
    decreases n,
{
    if n <= 1 {
        0
    } else {
        1 + log2_spec(n / 2)
    }
}

/// A number below `2^k` has fewer than `k` bits after the first.
pub proof fn lemma_log2_below(n: nat, k: nat)
    requires
        k >= 1,
        n < pow2(k),
    ensures
        log2_spec(n) < k,
    decreases k,
{
    if n > 1 {
        lemma_pow2_unfold(k);
        if k == 1 {
            assert(pow2(0) == 1) by {
                lemma2_to64();
            }
        } else {
            lemma_log2_below(n / 2, (k - 1) as nat);
        }
    }
}

/// A larger number never has fewer bits.
pub proof fn lemma_log2_grows(m: nat, n: nat)
    requires
        m <= n,
    ensures
        log2_spec(m) <= log2_spec(n),
    decreases n,
{
    if m > 1 {
        lemma_log2_grows(m / 2, n / 2);
    }
}

// mirror: crates/littleguy-core/src/entity.rs log2
pub fn log2(n: u32) -> (r: u32)
    ensures
        r == log2_spec(n as nat),
        r <= 31,
    decreases n,
{
    proof {
        lemma2_to64();
        lemma_log2_below(n as nat, 32);
        if n > 1 {
            lemma_log2_below((n / 2) as nat, 31);
        }
    }
    // mirror-begin log2
    if n <= 1 { 0 } else { 1 + log2(n / 2) }
    // mirror-end log2
}

/// The degree plus one, held in a `u32`.
pub open spec fn succ(degree: u32) -> nat {
    if degree == u32::MAX {
        degree as nat
    } else {
        (degree + 1) as nat
    }
}

/// The weighed score.
pub open spec fn weigh_spec(score: u16, degree: u32) -> int {
    score as int / (1 + log2_spec(succ(degree)) as int)
}

// mirror: crates/littleguy-core/src/entity.rs weigh
pub fn weigh(score: u16, degree: u32) -> (r: u16)
    ensures
        r == weigh_spec(score, degree),
        // A weight never raises a score.
        r <= score,
        // An entity of no other fact keeps the whole score.
        degree == 0 ==> r == score,
{
    proof {
        lemma_div_is_ordered_by_denominator(score as int, 1, 1 + log2_spec(succ(degree)) as int);
        assert(log2_spec(1) == 0);
    }
    // mirror-begin weigh
    let d = if degree == u32::MAX { degree } else { degree + 1 };
    (score as u32 / (1 + log2(d))) as u16
    // mirror-end weigh
}

/// A larger degree never gives more.
pub proof fn lemma_a_hub_gives_less(score: u16, a: u32, b: u32)
    requires
        a <= b,
    ensures
        weigh_spec(score, b) <= weigh_spec(score, a),
{
    lemma_log2_grows(succ(a), succ(b));
    lemma_div_is_ordered_by_denominator(
        score as int,
        1 + log2_spec(succ(a)) as int,
        1 + log2_spec(succ(b)) as int,
    );
}

} // verus!
