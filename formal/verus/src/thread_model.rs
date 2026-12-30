//! The model route of a side thread.
//!
//! `route` mirrors `littleguy-core/src/thread_model.rs`. The body between
//! the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// Where the calls of a thread go.
pub enum Route {
    Main,
    Relay,
    Own,
    Refused,
}

// mirror: crates/littleguy-core/src/thread_model.rs route
pub fn route(same: bool, relay: bool, routed: bool) -> (r: Route)
    ensures
        // A thread leaves the route of the main chat exactly when it is on
        // another provider.
        same <==> r is Main,
        // The provider itself gets a call only when no relay holds the key
        // of the main chat, and none is set.
        r is Own ==> !routed && !relay,
        // A relay that is set always serves, so the refusal means that none
        // is.
        r is Refused <==> !same && !relay && routed,
{
    // mirror-begin route
    if same {
        Route::Main
    } else if relay {
        Route::Relay
    } else if routed {
        Route::Refused
    } else {
        Route::Own
    }
    // mirror-end route
}

} // verus!
