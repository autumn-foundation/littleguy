//! A ship that failed holds the Sprite until a ship works (ADR
//! `a-failed-ship-holds-the-sprite`).
//!
//! A sleeping Sprite wakes for a moment, such as for a health check. A
//! ship that starts then can freeze with the next pause. It fails at the
//! wake after that, and its retry waits a few seconds. The Sprite can pause
//! again first, so the writes stay unsent through many wakes. The hold
//! starts at the failure and lasts through the retry.
//!
//! A ship can also hang through many short wakes. It then counts as no
//! failure, so a write that waits for over a minute holds the Sprite too.
//!
//! The hold counts awake time only, and ends at the cap of `lapse_holds`.
//! A replica that is down then lets the Sprite pause.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use autumn_web::db::fleet_replication::FleetReplication;
use littleguy_core::sprite_hold::lapse_holds;
use serde_json::Value;

use super::WAKE_GAP;
use super::freshness::waiting;
use crate::sprite_task::{Busy, busy};

/// How often the watch of a fleet looks for a failed ship. An idle Sprite
/// can be awake for a few seconds only, so the look comes soon.
const LOOK: Duration = Duration::from_secs(1);

/// The longest wait before the retry of a ship while the hold lasts. A
/// longer interval of the replica would spend the whole hold on one wait.
const RETRY: Duration = Duration::from_secs(5);

/// How long a write may wait for a ship before it holds the Sprite. A ship
/// on an awake Sprite ends well before that.
const BEHIND: Duration = Duration::from_secs(60);

/// The hold of the Sprite for the ships of one replica.
#[derive(Debug, Default)]
pub(super) struct ShipHold {
    failing: Option<Failing>,
}

/// Ships that fail, since the first one.
#[derive(Debug)]
struct Failing {
    /// The time of the last look.
    last: Instant,
    /// The awake time since the first failure, or since the last wake.
    held: Duration,
    /// The guard, until the cap.
    guard: Option<Busy>,
}

impl ShipHold {
    /// Records at `now` whether the last ship failed, or is late.
    pub(super) fn note(&mut self, failed: bool, now: Instant) {
        if !failed {
            self.failing = None;
            return;
        }
        let Some(failing) = &mut self.failing else {
            self.failing = Some(Failing {
                last: now,
                held: Duration::ZERO,
                guard: Some(busy()),
            });
            return;
        };
        let gap = now.saturating_duration_since(failing.last);
        failing.last = now;
        // A Sprite that a guard holds does not pause, so a long gap under a
        // guard is a slow ship. It counts toward the cap. Without that, an
        // outage with slow failures holds the Sprite forever.
        failing.held = if failing.guard.is_none() && gap > WAKE_GAP {
            Duration::ZERO
        } else {
            failing.held.saturating_add(gap)
        };
        let ms = u64::try_from(failing.held.as_millis()).unwrap_or(u64::MAX);
        if !lapse_holds(ms) {
            failing.guard = None;
        } else if failing.guard.is_none() {
            failing.guard = Some(busy());
        }
    }

    /// How long to wait for the next ship of a replica that ships every
    /// `interval`. The retry under a hold comes soon, so each look at the
    /// cap does too.
    pub(super) fn wait(&self, interval: Duration) -> Duration {
        if self.holds() {
            interval.min(RETRY)
        } else {
            interval
        }
    }

    /// Whether it holds the Sprite now.
    pub(super) fn holds(&self) -> bool {
        self.failing
            .as_ref()
            .is_some_and(|failing| failing.guard.is_some())
    }
}

/// Whether the `details` of the health indicator of a fleet count a ship
/// that failed: of a `SQLite` file, or of a memory generation.
pub(super) fn failing(details: &HashMap<String, Value>) -> bool {
    let count = |value: Option<&Value>| value.and_then(Value::as_u64).unwrap_or(0);
    let generations = details
        .get("generations")
        .and_then(|all| all.get("failing"));
    count(details.get("failing")) > 0 || count(generations) > 0
}

/// Whether the `details` of the health indicator of a fleet tell of writes
/// that wait since a ship longer ago than [`BEHIND`]. An idle file has a
/// ship long ago too, but no bytes that wait.
pub(super) fn behind(details: &HashMap<String, Value>) -> bool {
    let count = |key| details.get(key).and_then(Value::as_u64).unwrap_or(0);
    waiting(count("pending_bytes")) > 0 && count("worst_lag_seconds") >= BEHIND.as_secs()
}

/// Holds the Sprite while a ship of `replication` fails, or while its
/// writes wait for too long. autumn-web ships the tenant and the memory in
/// loops of its own, so the watch reads its health indicator. It ends when
/// the replication closes.
pub(super) fn watch(replication: &Arc<FleetReplication>) {
    let replication = Arc::downgrade(replication);
    tokio::spawn(async move {
        let mut hold = ShipHold::default();
        let mut every = tokio::time::interval(LOOK);
        every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            every.tick().await;
            let Some(indicator) = replication.upgrade().map(|open| open.indicator()) else {
                return;
            };
            let health = indicator.check().await;
            // The indicator holds the replication open. It goes before the
            // wait, so a close is not late.
            drop(indicator);
            let late = failing(&health.details) || behind(&health.details);
            hold.note(late, Instant::now());
        }
    });
}

#[cfg(test)]
mod tests;
