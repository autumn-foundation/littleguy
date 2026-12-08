//! The name kernel of a durable tenant (ADR 0048, ADR `durability`): which
//! owner names may name a tenant.
//!
//! Each function mirrors `littleguy-core/src/tenant_name.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// `b` may appear in a tenant name: `a`-`z`, `0`-`9`, `-` or `_`.
pub open spec fn tenant_byte(b: u8) -> bool {
    (97 <= b && b <= 122) || (48 <= b && b <= 57) || b == 45 || b == 95
}

/// What a tenant name is, read plainly.
pub open spec fn tenant_name(p: Seq<u8>) -> bool {
    1 <= p.len() <= 128 && p[0] != 45 && p[0] != 95
        && (forall|i: int| 0 <= i < p.len() ==> #[trigger] tenant_byte(p[i]))
}

/// The bytes of `.db`.
pub open spec fn db_suffix() -> Seq<u8> {
    seq![46u8, 100u8, 98u8]
}

/// The bytes of `.harvest.db`.
pub open spec fn harvest_suffix() -> Seq<u8> {
    seq![46u8, 104u8, 97u8, 114u8, 118u8, 101u8, 115u8, 116u8, 46u8, 100u8, 98u8]
}

// mirror: crates/littleguy-core/src/tenant_name.rs is_tenant_byte
fn is_tenant_byte(b: u8) -> (r: bool)
    ensures
        r <==> tenant_byte(b),
{
    // mirror-begin is_tenant_byte
    (97 <= b && b <= 122) || (48 <= b && b <= 57) || b == 45 || b == 95
    // mirror-end is_tenant_byte
}

// mirror: crates/littleguy-core/src/tenant_name.rs all_tenant_bytes
fn all_tenant_bytes(p: &[u8], i: usize) -> (r: bool)
    requires
        p@.len() < usize::MAX,
    ensures
        r <==> (forall|j: int| i <= j < p@.len() ==> #[trigger] tenant_byte(p@[j])),
    decreases p@.len() - i,
{
    // mirror-begin all_tenant_bytes
    i >= p.len() || (is_tenant_byte(p[i]) && all_tenant_bytes(p, i + 1))
    // mirror-end all_tenant_bytes
}

// mirror: crates/littleguy-core/src/tenant_name.rs is_tenant_name_bytes
pub fn is_tenant_name_bytes(p: &[u8]) -> (r: bool)
    requires
        p@.len() < usize::MAX,
    ensures
        // The kernel is exactly the plain reading of a tenant name.
        r <==> tenant_name(p@),
        // So an accepted name holds no `/`, which would leave the folder,
        r ==> (forall|i: int| 0 <= i < p@.len() ==> #[trigger] p@[i] != 47),
        // and no `.`, so it is never hidden, never `..`, and never holds a
        // suffix of another file.
        r ==> (forall|i: int| 0 <= i < p@.len() ==> #[trigger] p@[i] != 46),
{
    let r =
    // mirror-begin is_tenant_name_bytes
    !p.is_empty() && p.len() <= 128 && p[0] != 45 && p[0] != 95 && all_tenant_bytes(p, 0)
    // mirror-end is_tenant_name_bytes
    ;
    proof {
        if r {
            assert forall|i: int| 0 <= i < p@.len() implies #[trigger] p@[i] != 47 by {
                assert(tenant_byte(p@[i]));
            }
            assert forall|i: int| 0 <= i < p@.len() implies #[trigger] p@[i] != 46 by {
                assert(tenant_byte(p@[i]));
            }
        }
    }
    r
}

/// The database of one tenant is never the runtime of a tenant:
/// `a.db` and `b.harvest.db` differ for all tenant names `a` and `b`.
pub proof fn lemma_database_is_never_a_runtime(a: Seq<u8>, b: Seq<u8>)
    requires
        tenant_name(a),
        tenant_name(b),
    ensures
        a + db_suffix() != b + harvest_suffix(),
{
    let left = a + db_suffix();
    let right = b + harvest_suffix();
    if left =~= right {
        // The lengths match, so `a` is 8 bytes longer than `b`.
        assert(left.len() == right.len());
        assert(a.len() == b.len() + 8);
        // At the end of `b`, the right side holds `.`, and `a` holds none.
        assert(right[b.len() as int] == 46u8);
        assert(left[b.len() as int] == a[b.len() as int]);
        assert(tenant_byte(a[b.len() as int]));
        assert(false);
    }
}

/// Two tenants with other names never share a database file.
pub proof fn lemma_names_keep_files_apart(a: Seq<u8>, b: Seq<u8>)
    requires
        tenant_name(a),
        tenant_name(b),
        a != b,
    ensures
        a + db_suffix() != b + db_suffix(),
        a + harvest_suffix() != b + harvest_suffix(),
{
    if a + db_suffix() =~= b + db_suffix() {
        assert(a.len() == b.len());
        assert forall|i: int| 0 <= i < a.len() implies a[i] == b[i] by {
            assert((a + db_suffix())[i] == (b + db_suffix())[i]);
        }
        assert(a =~= b);
    }
    if a + harvest_suffix() =~= b + harvest_suffix() {
        assert(a.len() == b.len());
        assert forall|i: int| 0 <= i < a.len() implies a[i] == b[i] by {
            assert((a + harvest_suffix())[i] == (b + harvest_suffix())[i]);
        }
        assert(a =~= b);
    }
}

} // verus!
