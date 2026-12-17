//! The route kernel of a project tool: where one call runs.
//!
//! Each function mirrors `littleguy-core/src/project_sprite.rs`. The body
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// Where one call of a project tool runs.
pub enum Route {
    Sprite(usize),
    Local,
    Refuse,
}

// mirror: crates/littleguy-core/src/project_sprite.rs route
pub fn route(
    sprites: &[bool],
    on: &[bool],
    named: usize,
    attended: bool,
    writes: bool,
    sprite_only: bool,
) -> (r: Route)
    ensures
        // A call reaches only the project Sprite of the project that it
        // names, and only when that project has `sprite = true`.
        r is Sprite ==> r->Sprite_0 == named && named < sprites@.len()
            && sprites@[named as int],
        // A project that the list does not hold gets no route.
        named >= sprites@.len() || named >= on@.len() ==> r is Refuse,
        // A write of a run that no person watches never runs in a project
        // whose `unattended` is off.
        !attended && writes && named < on@.len() && !on@[named as int] ==> r is Refuse,
        // A tool of the project Sprite never runs in the local checkout.
        r is Local ==> !sprite_only && !sprites@[named as int],
        // The local checkout never takes a call of a project with
        // `sprite = true`: such a call goes to its own project Sprite or
        // nowhere.
        named < sprites@.len() && sprites@[named as int] ==> !(r is Local),
        // A call that may run goes to the project Sprite of a project with
        // `sprite = true`.
        named < sprites@.len() && named < on@.len() && sprites@[named as int]
            && (attended || !writes || on@[named as int]) ==> r is Sprite,
{
    // mirror-begin route
    if named >= sprites.len() || named >= on.len() || (!attended && writes && !on[named]) {
        Route::Refuse
    } else if sprites[named] {
        Route::Sprite(named)
    } else if sprite_only {
        Route::Refuse
    } else {
        Route::Local
    }
    // mirror-end route
}

} // verus!
