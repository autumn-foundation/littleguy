//! The colleague kernel (ADR `a-colleague-is-not-the-owner`): which ids a
//! colleague may give, and what its words may make the assistant do.
//!
//! Each function mirrors `littleguy-core/src/colleague.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// `b` may appear in an id: a letter, a digit, `:`, `_`, `-`, `.` or `@`.
pub open spec fn id_byte(b: u8) -> bool {
    (97 <= b && b <= 122) || (65 <= b && b <= 90) || (48 <= b && b <= 57) || b == 58 || b == 95
        || b == 45 || b == 46 || b == 64
}

/// What a colleague id is, read plainly.
pub open spec fn colleague_id(p: Seq<u8>) -> bool {
    1 <= p.len() <= 64 && (forall|i: int| 0 <= i < p.len() ==> #[trigger] id_byte(p[i]))
}

// mirror: crates/littleguy-core/src/colleague.rs is_id_byte
fn is_id_byte(b: u8) -> (r: bool)
    ensures
        r <==> id_byte(b),
{
    // mirror-begin is_id_byte
    (97 <= b && b <= 122)
        || (65 <= b && b <= 90)
        || (48 <= b && b <= 57)
        || b == 58
        || b == 95
        || b == 45
        || b == 46
        || b == 64
    // mirror-end is_id_byte
}

// mirror: crates/littleguy-core/src/colleague.rs all_id_bytes
fn all_id_bytes(p: &[u8], i: usize) -> (r: bool)
    requires
        p@.len() < usize::MAX,
    ensures
        r <==> (forall|j: int| i <= j < p@.len() ==> #[trigger] id_byte(p@[j])),
    decreases p@.len() - i,
{
    // mirror-begin all_id_bytes
    i >= p.len() || (is_id_byte(p[i]) && all_id_bytes(p, i + 1))
    // mirror-end all_id_bytes
}

// mirror: crates/littleguy-core/src/colleague.rs is_colleague_id_bytes
pub fn is_colleague_id_bytes(p: &[u8]) -> (r: bool)
    requires
        p@.len() < usize::MAX,
    ensures
        // The kernel is exactly the plain reading of an id.
        r <==> colleague_id(p@),
        // So an id never closes the frame with `]`,
        r ==> (forall|i: int| 0 <= i < p@.len() ==> #[trigger] p@[i] != 93),
        // and holds no space and no control byte, so no line break.
        r ==> (forall|i: int| 0 <= i < p@.len() ==> #[trigger] p@[i] > 32 && p@[i] < 127),
{
    let r =
    // mirror-begin is_colleague_id_bytes
    !p.is_empty() && p.len() <= 64 && all_id_bytes(p, 0)
    // mirror-end is_colleague_id_bytes
    ;
    proof {
        if r {
            assert forall|i: int| 0 <= i < p@.len() implies #[trigger] p@[i] != 93 by {
                assert(id_byte(p@[i]));
            }
            assert forall|i: int| 0 <= i < p@.len() implies #[trigger] p@[i] > 32 && p@[i] < 127 by {
                assert(id_byte(p@[i]));
            }
        }
    }
    r
}

/// What the daemon does with one tool call.
pub enum Verdict {
    Pass,
    Ask,
    Refuse,
}

// mirror: crates/littleguy-core/src/colleague.rs verdict
pub fn verdict(colleague: bool, reads_only: bool, can_ask: bool) -> (r: Verdict)
    ensures
        // With no colleague in the conversation, the rule holds nothing.
        !colleague ==> r is Pass,
        // A call that only reads always passes.
        reads_only ==> r is Pass,
        // After a colleague, a call that does more never passes: the owner
        // approves it, or it does not run.
        colleague && !reads_only ==> !(r is Pass),
        // It waits for the owner exactly when a gate can record it.
        colleague && !reads_only ==> (r is Ask <==> can_ask),
{
    // mirror-begin verdict
    if !colleague || reads_only {
        Verdict::Pass
    } else if can_ask {
        Verdict::Ask
    } else {
        Verdict::Refuse
    }
    // mirror-end verdict
}

} // verus!
