//! The resend kernel: whether a call that broke goes once more.
//!
//! The function mirrors `littleguy-core/src/resend.rs`. The body between
//! the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

// mirror: crates/littleguy-core/src/resend.rs resend
pub fn resend(broke: bool, timed_out: bool, repeatable: bool, sent: u32) -> (r: bool)
    ensures
        // A call goes twice at most: only the first send may resend.
        r ==> sent == 1,
        // A call that is not repeatable goes once.
        !repeatable ==> !r,
        // A slow host is not a broken connection.
        timed_out ==> !r,
        // A call that got an answer goes once.
        !broke ==> !r,
        // A first send that broke, of a repeatable call, always resends.
        broke && !timed_out && repeatable && sent == 1 ==> r,
{
    // mirror-begin
    broke && !timed_out && repeatable && sent == 1
    // mirror-end
}

} // verus!
