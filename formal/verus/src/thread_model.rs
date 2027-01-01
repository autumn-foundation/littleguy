//! The model route of a side thread.
//!
//! `route` and `from_main` mirror `littleguy-core/src/thread_model.rs`. The
//! bodies between the mirror markers must match the Rust source token for
//! token.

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

// mirror: crates/littleguy-core/src/thread_model.rs from_main
pub fn from_main(same: bool, named: bool) -> (r: bool)
    ensures
        r == fills(same, named),
{
    // mirror-begin from_main
    same && !named
    // mirror-end from_main
}

pub open spec fn fills(same: bool, named: bool) -> bool {
    same && !named
}

/// The part that a thread runs with: the one that it names, or the one of
/// the main chat where that fits, or none.
pub open spec fn part(own: Option<int>, main: Option<int>, fills: bool) -> Option<int> {
    if own is Some {
        own
    } else if fills {
        main
    } else {
        None
    }
}

/// A thread keeps the choice that the main chat of its open filled. Once that
/// choice has a name, no later main chat changes the name or the effort.
proof fn a_filled_choice_stays(
    name: Option<int>,
    effort: Option<int>,
    name_then: Option<int>,
    effort_then: Option<int>,
    same_then: bool,
    name_later: Option<int>,
    effort_later: Option<int>,
    same_later: bool,
)
    ensures
        ({
            let then = fills(same_then, name is Some);
            let kept_name = part(name, name_then, then);
            let kept_effort = part(effort, effort_then, then);
            let later = fills(same_later, kept_name is Some);
            kept_name is Some ==> part(kept_name, name_later, later) == kept_name && part(
                kept_effort,
                effort_later,
                later,
            ) == kept_effort
        }),
{
}

} // verus!
