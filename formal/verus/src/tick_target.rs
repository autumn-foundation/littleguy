//! Where the answer of a tick goes (ADR `heartbeat-news-reaches-a-chat`).
//!
//! The function mirrors `littleguy-core/src/tick_target.rs`. The body
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// The kind of a tick, as far as a chat cares.
#[derive(PartialEq, Eq, Clone, Copy)]
pub enum TickKind {
    Other,
    Brief,
    Heartbeat,
}

/// Whose user gets an answer.
#[derive(PartialEq, Eq, Clone, Copy)]
pub enum Target {
    Nobody,
    Brief,
    Heartbeat,
}

// mirror: crates/littleguy-core/src/tick_target.rs target
pub fn target(
    tick: bool,
    kind: TickKind,
    answered: bool,
    brief: bool,
    heartbeat: bool,
) -> (r: Target)
    ensures
        // The user of the brief gets exactly the brief ticks, and only
        // while that delivery is on.
        (r == Target::Brief) <==> (tick && kind == TickKind::Brief && brief),
        // The user of the heartbeat gets exactly the heartbeat ticks that
        // ended with an answer, and only while that delivery is on.
        (r == Target::Heartbeat) <==> (tick && kind == TickKind::Heartbeat && heartbeat && answered),
        // An answer to a person, a reflection and a booked wake reach
        // nobody.
        !tick || kind == TickKind::Other ==> r == Target::Nobody,
        // With both deliveries off, nothing leaves the web chat.
        !brief && !heartbeat ==> r == Target::Nobody,
{
    // mirror-begin target
    match kind {
        TickKind::Brief if tick && brief => Target::Brief,
        TickKind::Heartbeat if tick && heartbeat && answered => Target::Heartbeat,
        TickKind::Brief | TickKind::Heartbeat | TickKind::Other => Target::Nobody,
    }
    // mirror-end target
}

} // verus!
