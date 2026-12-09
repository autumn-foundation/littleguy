//! The slot watch kernel (ADR `a-lapsed-lease-renews`): what a durable
//! host does when it reads the claim on the slot of its tenant.
//!
//! The host opened its tenant under an epoch that zerg granted. A local
//! lease guards that epoch. A Sprite that sleeps through its lease wakes
//! with the local lease over, while zerg may still hold the slot for it.
//! That is a lapse, not a loss: the host renews, and serves on. Only a
//! claim under another epoch, or no claim at all, stops the host.
//!
//! - `live` is the epoch of the local lease while it runs.
//! - `held` is the epoch that the host still holds, whether its local
//!   lease runs or not. A renewal that zerg refuses drops it.
//! - `opened` is the epoch that the tenant opened under.
//!
//! `formal/verus/src/slot_watch.rs` proves that the host never serves
//! under an epoch other than `opened`. The body between the mirror markers
//! matches the proof.

/// What the slot watch does with the claim of the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotWatch {
    /// The local lease runs under the epoch that the tenant opened under.
    Serving,
    /// The host still holds the epoch that the tenant opened under, but
    /// its local lease ran out. The host renews now.
    Lapsed,
    /// The host lost the slot, or holds it under another epoch. It stops.
    Lost,
}

/// The verdict on the claim of the host: see the module comment.
#[must_use]
pub const fn watch_slot(live: Option<u64>, held: Option<u64>, opened: Option<u64>) -> SlotWatch {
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

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn a_running_lease_under_the_opened_epoch_serves() {
        assert_eq!(watch_slot(Some(4), Some(4), Some(4)), SlotWatch::Serving);
    }

    #[test]
    fn a_lease_that_ran_out_under_the_opened_epoch_renews() {
        assert_eq!(watch_slot(None, Some(4), Some(4)), SlotWatch::Lapsed);
    }

    #[test]
    fn a_refused_renewal_stops_the_host() {
        assert_eq!(watch_slot(None, None, Some(4)), SlotWatch::Lost);
    }

    #[test]
    fn another_epoch_stops_the_host() {
        assert_eq!(watch_slot(Some(5), Some(5), Some(4)), SlotWatch::Lost);
        assert_eq!(watch_slot(None, Some(5), Some(4)), SlotWatch::Lost);
    }

    #[test]
    fn a_tenant_without_an_epoch_serves_until_a_claim_appears() {
        assert_eq!(watch_slot(None, None, None), SlotWatch::Serving);
        assert_eq!(watch_slot(Some(1), Some(1), None), SlotWatch::Lost);
    }

    proptest! {
        #[test]
        fn the_host_never_serves_under_another_epoch(
            live in proptest::option::of(0u64..4),
            held in proptest::option::of(0u64..4),
            opened in proptest::option::of(0u64..4),
        ) {
            match watch_slot(live, held, opened) {
                SlotWatch::Serving => prop_assert_eq!(live, opened),
                SlotWatch::Lapsed => {
                    prop_assert!(opened.is_some());
                    prop_assert_eq!(live, None);
                    prop_assert_eq!(held, opened);
                }
                SlotWatch::Lost => prop_assert!(
                    live != opened && (live.is_some() || held != opened || opened.is_none())
                ),
            }
        }
    }
}
