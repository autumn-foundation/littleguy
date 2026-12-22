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

/// Which of the two deliveries is on.
#[derive(PartialEq, Eq, Clone, Copy)]
pub struct On {
    pub brief: bool,
    pub heartbeat: bool,
}

// mirror: crates/littleguy-core/src/tick_target.rs target
pub fn target(tick: bool, kind: TickKind, answered: bool, on: On) -> (r: Target)
    ensures
        // The user of the brief gets exactly the brief ticks, and only
        // while that delivery is on.
        (r == Target::Brief) <==> (tick && kind == TickKind::Brief && on.brief),
        // The user of the heartbeat gets exactly the heartbeat ticks that
        // ended with an answer, and only while that delivery is on.
        (r == Target::Heartbeat) <==> (tick && kind == TickKind::Heartbeat && on.heartbeat && answered),
        // An answer to a person, a reflection and a booked wake reach
        // nobody.
        !tick || kind == TickKind::Other ==> r == Target::Nobody,
        // With both deliveries off, nothing leaves the web chat.
        !on.brief && !on.heartbeat ==> r == Target::Nobody,
{
    // mirror-begin target
    match kind {
        TickKind::Brief if tick && on.brief => Target::Brief,
        TickKind::Heartbeat if tick && on.heartbeat && answered => Target::Heartbeat,
        TickKind::Brief | TickKind::Heartbeat | TickKind::Other => Target::Nobody,
    }
    // mirror-end target
}

} // verus!
