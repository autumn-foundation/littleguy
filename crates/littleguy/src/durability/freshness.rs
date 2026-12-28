//! How current each replica is, for the metrics (ADR
//! `the-four-golden-signals`).
//!
//! lg ships the runtime itself, so each ship tells its state. autumn-web
//! ships the tenant and the memory, and tells their state through its
//! health indicator.

use autumn_web::replication::TickReport;

use crate::telemetry::metrics;

/// The most bytes of a WAL that holds no frame: its header. A checkpoint
/// leaves the header, so an idle database can wait with that much forever.
const WAL_HEADER: u64 = 32;

/// `bytes` that wait, or zero when no write is in them.
const fn waiting(bytes: u64) -> u64 {
    if bytes <= WAL_HEADER { 0 } else { bytes }
}

/// Records a ship of `replica` that worked. Many side threads can ship at
/// once, so only the runtime of the main chat has gauges.
pub(super) fn shipped(replica: &'static str, report: &TickReport) {
    metrics::replica_event(replica, "shipped", report.segments);
    metrics::replica_event(replica, "snapshot", u64::from(report.snapshot_taken));
    metrics::replica_event(replica, "pruned", report.pruned_generations);
    if replica == super::RUNTIME {
        metrics::replica_ship(replica, Some(waiting(report.pending_bytes)));
    }
}

/// Records a ship of `replica` that failed.
pub(super) fn failed(replica: &'static str) {
    metrics::replica_event(replica, "failed", 1);
    if replica == super::RUNTIME {
        metrics::replica_ship(replica, None);
    }
}

#[cfg(feature = "otel")]
pub(super) use fleet::watch;

#[cfg(feature = "otel")]
mod fleet {
    use std::collections::HashMap;
    use std::pin::pin;
    use std::sync::{Arc, Mutex, PoisonError};
    use std::task::{Context, Poll, Waker};
    use std::time::{Duration, Instant};

    use autumn_web::db::fleet_replication::FleetReplication;
    use serde_json::Value;

    use super::waiting;
    use crate::telemetry::metrics::{self, Freshness};

    /// Reads the freshness of `replication` as the replica `name` at each
    /// export. A replication that closed sends nothing.
    pub fn watch(name: &'static str, replication: &Arc<FleetReplication>) {
        let replication = Arc::downgrade(replication);
        let since = Mutex::new(None);
        metrics::watch_replica(name, move || {
            let indicator = replication.upgrade()?.indicator();
            // The check only reads counters, so it is ready at once.
            let mut check = pin!(indicator.check());
            let Poll::Ready(health) = check.as_mut().poll(&mut Context::from_waker(Waker::noop()))
            else {
                return None;
            };
            let mut since = since.lock().unwrap_or_else(PoisonError::into_inner);
            freshness(&health.details, Instant::now(), &mut since)
        });
    }

    /// The freshness that the `details` of the health indicator tell at
    /// `now`. `since` keeps when the oldest write that waits came.
    ///
    /// A file of `SQLite` ships its WAL, and counts the bytes that wait. A
    /// memory ships whole generations and counts none. A folder with no
    /// open database has no freshness.
    pub(super) fn freshness(
        details: &HashMap<String, Value>,
        now: Instant,
        since: &mut Option<Instant>,
    ) -> Option<Freshness> {
        let count = |value: Option<&Value>| value.and_then(Value::as_u64).unwrap_or(0);
        let generations = details.get("generations");
        let of = |key: &str| generations.and_then(|all| all.get(key));
        let files = count(details.get("databases"));
        if files == 0 && count(of("databases")) == 0 {
            return None;
        }
        let pending = (files > 0).then(|| waiting(count(details.get("pending_bytes"))));
        let failing = count(details.get("failing")) > 0 || count(of("failing")) > 0;
        let lag = count(details.get("worst_lag_seconds")).max(count(of("worst_lag_seconds")));
        let shipped = Duration::from_secs(lag);
        if failing || pending.is_some_and(|bytes| bytes > 0) {
            // The write came after the last ship that worked.
            since.get_or_insert_with(|| now.checked_sub(shipped).unwrap_or(now));
        } else {
            *since = None;
        }
        Some(Freshness {
            shipped,
            pending,
            unsent: since.map_or(Duration::ZERO, |since| now.saturating_duration_since(since)),
            failing,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::waiting;

    #[test]
    fn a_wal_with_only_its_header_waits_for_nothing() {
        assert_eq!(waiting(0), 0);
        assert_eq!(waiting(32), 0);
        assert_eq!(waiting(33), 33);
    }

    #[cfg(feature = "otel")]
    mod fleet {
        use std::collections::HashMap;
        use std::time::{Duration, Instant};

        use serde_json::{Value, json};

        use super::super::fleet::freshness;

        fn details(value: Value) -> HashMap<String, Value> {
            serde_json::from_value(value).unwrap()
        }

        #[test]
        fn a_folder_with_no_database_has_no_freshness() {
            let empty = details(json!({"databases": 0, "generations": {"databases": 0}}));
            assert_eq!(freshness(&empty, Instant::now(), &mut None), None);
        }

        #[test]
        fn an_idle_tenant_is_not_a_stalled_one() {
            let start = Instant::now();
            let mut since = None;
            let idle = details(
                json!({"databases": 1, "failing": 0, "pending_bytes": 32, "worst_lag_seconds": 4}),
            );
            let fresh = freshness(&idle, start, &mut since).unwrap();
            assert_eq!(fresh.unsent, Duration::ZERO);
            assert_eq!(fresh.pending, Some(0));
            assert_eq!(fresh.shipped, Duration::from_secs(4));
            // Each pass works, and the bytes never go down. The age counts
            // on from the first look.
            let busy = details(
                json!({"databases": 1, "failing": 0, "pending_bytes": 900, "worst_lag_seconds": 1}),
            );
            let first = start + Duration::from_secs(10);
            freshness(&busy, first, &mut since);
            let fresh = freshness(&busy, first + Duration::from_secs(60), &mut since).unwrap();
            assert_eq!(fresh.unsent, Duration::from_secs(61));
            assert!(!fresh.failing);
            freshness(&idle, first + Duration::from_secs(70), &mut since);
            assert_eq!(since, None);
        }

        #[test]
        fn a_memory_that_does_not_ship_ages_with_no_byte_count() {
            let now = Instant::now() + Duration::from_secs(1000);
            let stuck = details(json!({
                "databases": 0,
                "pending_bytes": 0,
                "generations": {"databases": 1, "failing": 1, "worst_lag_seconds": 700},
            }));
            let fresh = freshness(&stuck, now, &mut None).unwrap();
            assert!(fresh.failing);
            assert_eq!(fresh.pending, None);
            assert_eq!(fresh.unsent, Duration::from_secs(700));
        }
    }
}
