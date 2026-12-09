//! The slot watch kernel of a durable host: serve, renew, or stop.
//!
//! The function mirrors `littleguy-core/src/slot_watch.rs`. The body
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// What the slot watch does with the claim of the host.
pub enum SlotWatch {
    Serving,
    Lapsed,
    Lost,
}

// mirror: crates/littleguy-core/src/slot_watch.rs watch_slot
pub fn watch_slot(live: Option<u64>, held: Option<u64>, opened: Option<u64>) -> (r: SlotWatch)
    ensures
        // The host serves only under the epoch that the tenant opened under.
        r is Serving ==> live == opened,
        // A lapse keeps the opened epoch, with no local lease running.
        r is Lapsed ==> opened is Some && live is None && held == opened,
        // A running lease under the opened epoch always serves.
        live == opened ==> r is Serving,
        // A running lease under another epoch always stops the host.
        live is Some && live != opened ==> r is Lost,
        // A claim that zerg dropped stops the host.
        live is None && held is None && opened is Some ==> r is Lost,
{
    // mirror-begin
    match opened {
        None => match live {
            None => SlotWatch::Serving,
            Some(_) => SlotWatch::Lost,
        },
        Some(epoch) => match live {
            Some(now) => {
                if now == epoch {
                    SlotWatch::Serving
                } else {
                    SlotWatch::Lost
                }
            }
            None => match held {
                Some(kept) => {
                    if kept == epoch {
                        SlotWatch::Lapsed
                    } else {
                        SlotWatch::Lost
                    }
                }
                None => SlotWatch::Lost,
            },
        },
    }
    // mirror-end
}

} // verus!
