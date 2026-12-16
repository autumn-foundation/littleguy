//! The clash kernel of two git refs (ADR `coding-in-a-project`).
//!
//! Each function mirrors `littleguy-core/src/ref_clash.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.
//!
//! Git can keep a ref as a file. Two names clash when one name starts
//! with the other name and then a `/`. Then git must keep one name as a
//! file and as a folder at the same time.

use vstd::prelude::*;

verus! {

/// `a` is a folder of `b`: `b` starts with `a` and then a `/`.
pub open spec fn folder_of(a: Seq<u8>, b: Seq<u8>) -> bool {
    a.len() < b.len() && b[a.len() as int] == 47 && b.subrange(0, a.len() as int) == a
}

/// `a` and `b` cannot both be refs.
pub open spec fn clash(a: Seq<u8>, b: Seq<u8>) -> bool {
    folder_of(a, b) || folder_of(b, a)
}

/// `a` and `b` have the same byte at each position from `from` up to, but
/// not including, `to`.
pub open spec fn same(a: Seq<u8>, b: Seq<u8>, from: int, to: int) -> bool {
    forall|j: int| from <= j < to ==> #[trigger] a[j] == b[j]
}

// mirror: crates/littleguy-core/src/ref_clash.rs same_from
fn same_from(a: &[u8], b: &[u8], i: usize, n: usize) -> (r: bool)
    requires
        n <= a@.len(),
        n <= b@.len(),
    ensures
        r <==> same(a@, b@, i as int, n as int),
    decreases n - i,
{
    let r =
    // mirror-begin same_from
    i >= n || (a[i] == b[i] && same_from(a, b, i + 1, n))
    // mirror-end same_from
    ;
    proof {
        if i < n {
            if r {
                assert forall|j: int| i <= j < n implies #[trigger] a@[j] == b@[j] by {
                    if j > i {
                        assert(same(a@, b@, i + 1, n as int));
                    }
                }
            } else if a@[i as int] == b@[i as int] {
                assert(!same(a@, b@, i + 1, n as int));
                let j = choose|j: int| i + 1 <= j < n && !(#[trigger] a@[j] == b@[j]);
                assert(a@[j] != b@[j]);
            }
        }
    }
    r
}

// mirror: crates/littleguy-core/src/ref_clash.rs is_folder_of
fn is_folder_of(a: &[u8], b: &[u8]) -> (r: bool)
    ensures
        r <==> folder_of(a@, b@),
{
    let r =
    // mirror-begin is_folder_of
    a.len() < b.len() && b[a.len()] == 47 && same_from(a, b, 0, a.len())
    // mirror-end is_folder_of
    ;
    proof {
        if a@.len() < b@.len() {
            let n = a@.len() as int;
            assert(same(a@, b@, 0, n) <==> b@.subrange(0, n) == a@) by {
                if same(a@, b@, 0, n) {
                    assert(b@.subrange(0, n) =~= a@);
                }
                if b@.subrange(0, n) == a@ {
                    assert forall|j: int| 0 <= j < n implies #[trigger] a@[j] == b@[j] by {
                        assert(b@.subrange(0, n)[j] == b@[j]);
                    }
                }
            }
        }
    }
    r
}

// mirror: crates/littleguy-core/src/ref_clash.rs refs_clash_bytes
pub fn refs_clash_bytes(a: &[u8], b: &[u8]) -> (r: bool)
    ensures
        // The kernel is exactly the plain reading of a clash.
        r <==> clash(a@, b@),
        // So it does not depend on the order of the two names,
        r <==> clash(b@, a@),
        // and a name never clashes with itself.
        a@ == b@ ==> !r,
{
    // mirror-begin refs_clash_bytes
    is_folder_of(a, b) || is_folder_of(b, a)
    // mirror-end refs_clash_bytes
}

} // verus!
