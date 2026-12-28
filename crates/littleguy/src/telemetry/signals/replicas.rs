//! How current the replicas are (zerg roadmap entry `replica-freshness`).

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};

use opentelemetry::KeyValue;
use opentelemetry::metrics::{Counter, Meter};

use super::locked;

/// How current the replica of one database is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Freshness {
    /// The time since the last ship that worked.
    pub shipped: Duration,
    /// The bytes that wait. `None` when the replica does not count them.
    pub pending: Option<u64>,
    /// The age of the oldest write that the replica may miss. It is zero
    /// for an idle replica, and an upper bound otherwise.
    pub unsent: Duration,
    /// Whether the last ship failed.
    pub failing: bool,
}

/// Reads the [`Freshness`] of a replica that keeps its own status.
type Watched = Box<dyn Fn() -> Option<Freshness> + Send + Sync>;

/// The ships of a replica that this process runs itself.
#[derive(Debug, Clone, Copy)]
struct Ships {
    /// The last ship that worked, or the start of the first one.
    shipped: Instant,
    pending: u64,
    /// Since when a write may wait.
    unsent: Option<Instant>,
    failing: bool,
}

impl Ships {
    /// The state before the first ship, which starts at `now`.
    const fn new(now: Instant) -> Self {
        Self {
            shipped: now,
            pending: 0,
            unsent: None,
            failing: false,
        }
    }

    /// Notes a ship that ended at `now` and left `pending` bytes, or
    /// failed.
    ///
    /// A write that waits came after the last ship that worked, so its age
    /// counts from there. Only a ship that leaves nothing ends the age. A
    /// lease renewal is no ship, so it never clears a failure.
    fn note(&mut self, now: Instant, pending: Option<u64>) {
        let since = self.unsent.unwrap_or(self.shipped);
        self.failing = pending.is_none();
        self.unsent = (pending != Some(0)).then_some(since);
        if let Some(pending) = pending {
            self.pending = pending;
            self.shipped = now;
        }
    }

    fn freshness(&self, now: Instant) -> Freshness {
        Freshness {
            shipped: now.saturating_duration_since(self.shipped),
            pending: Some(self.pending),
            unsent: self
                .unsent
                .map_or(Duration::ZERO, |since| now.saturating_duration_since(since)),
            failing: self.failing,
        }
    }
}

/// The replicas that the gauges read.
#[derive(Default)]
struct Board {
    ships: Mutex<BTreeMap<&'static str, Ships>>,
    watched: Mutex<BTreeMap<&'static str, Watched>>,
}

impl Board {
    fn ship(&self, db: &'static str, now: Instant, pending: Option<u64>) {
        locked(&self.ships)
            .entry(db)
            .or_insert_with(|| Ships::new(now))
            .note(now, pending);
    }

    /// The freshness of each replica at `now`.
    fn replicas(&self, now: Instant) -> Vec<(&'static str, Freshness)> {
        let mut all: Vec<_> = locked(&self.ships)
            .iter()
            .map(|(db, ships)| (*db, ships.freshness(now)))
            .collect();
        all.extend(
            locked(&self.watched)
                .iter()
                .filter_map(|(db, read)| Some((*db, read()?))),
        );
        all
    }
}

static BOARD: LazyLock<Arc<Board>> = LazyLock::new(Arc::default);
static EVENTS: OnceLock<Counter<u64>> = OnceLock::new();

fn gauges(meter: &Meter, board: &Arc<Board>) {
    let seconds = |name: &'static str, what: &'static str, value: fn(&Freshness) -> f64| {
        let board = Arc::clone(board);
        let _ = meter
            .f64_observable_gauge(name)
            .with_unit("s")
            .with_description(what)
            .with_callback(move |gauge| {
                for (db, fresh) in board.replicas(Instant::now()) {
                    gauge.observe(value(&fresh), &[KeyValue::new("lg.db", db)]);
                }
            })
            .build();
    };
    seconds(
        "lg.replica.last_ship.age",
        "The time since the last ship that worked",
        |fresh| fresh.shipped.as_secs_f64(),
    );
    seconds(
        "lg.replica.unsent.age",
        "The most time that a write waits for the replica. Zero is an idle replica",
        |fresh| fresh.unsent.as_secs_f64(),
    );
    let counts = |name: &'static str, what: &'static str, value: fn(&Freshness) -> Option<u64>| {
        let board = Arc::clone(board);
        let _ = meter
            .u64_observable_gauge(name)
            .with_description(what)
            .with_callback(move |gauge| {
                for (db, fresh) in board.replicas(Instant::now()) {
                    if let Some(value) = value(&fresh) {
                        gauge.observe(value, &[KeyValue::new("lg.db", db)]);
                    }
                }
            })
            .build();
    };
    counts(
        "lg.replica.pending",
        "The bytes that wait for the replica",
        |fresh| fresh.pending,
    );
    counts(
        "lg.replica.failing",
        "1 when the last ship failed",
        |fresh| Some(u64::from(fresh.failing)),
    );
}

fn events(meter: &Meter) -> Counter<u64> {
    meter
        .u64_counter("lg.replica.events")
        .with_description("What the replication did: ships, failures, lapses, reopens, prunes")
        .build()
}

pub(super) fn start(meter: &Meter) {
    gauges(meter, &BOARD);
    let _ = EVENTS.set(events(meter));
}

/// Records `count` times that the replication of `db` did `event`.
pub fn replica_event(db: &'static str, event: &'static str, count: u64) {
    if let Some(events) = EVENTS.get().filter(|_| count > 0) {
        events.add(
            count,
            &[
                KeyValue::new("lg.db", db),
                KeyValue::new("lg.replica.event", event),
            ],
        );
    }
}

/// Notes a ship of `db` that ended now and left `pending` bytes. `None` is
/// a ship that failed.
pub fn replica_ship(db: &'static str, pending: Option<u64>) {
    BOARD.ship(db, Instant::now(), pending);
}

/// Reads the freshness of the replica of `db` from `read`, at each export.
pub fn watch_replica(
    db: &'static str,
    read: impl Fn() -> Option<Freshness> + Send + Sync + 'static,
) {
    locked(&BOARD.watched).insert(db, Box::new(read));
}

#[cfg(test)]
mod tests {
    use super::super::testing::{metrics_of, points};
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn an_idle_replica_has_no_unsent_age() {
        let start = Instant::now();
        let mut ships = Ships::new(start);
        ships.note(start + SECOND, Some(0));
        let fresh = ships.freshness(start + 100 * SECOND);
        assert_eq!(fresh.shipped, 99 * SECOND);
        assert_eq!(fresh.unsent, Duration::ZERO);
        assert_eq!(fresh.pending, Some(0));
        assert!(!fresh.failing);
    }

    #[test]
    fn a_stalled_writer_ages_from_the_last_ship_that_worked() {
        let start = Instant::now();
        let mut ships = Ships::new(start);
        ships.note(start + SECOND, Some(0));
        // A failed ship: a write since the last good one may wait.
        ships.note(start + 5 * SECOND, None);
        let fresh = ships.freshness(start + 11 * SECOND);
        assert_eq!(fresh.unsent, 10 * SECOND);
        assert_eq!(fresh.shipped, 10 * SECOND);
        assert!(fresh.failing);
        // A ship that works and leaves bytes clears the failure, not the age.
        ships.note(start + 12 * SECOND, Some(64));
        let fresh = ships.freshness(start + 21 * SECOND);
        assert_eq!(fresh.unsent, 20 * SECOND);
        assert_eq!(fresh.pending, Some(64));
        assert!(!fresh.failing);
        // Only a ship that leaves nothing ends the age.
        ships.note(start + 22 * SECOND, Some(0));
        assert_eq!(ships.freshness(start + 30 * SECOND).unsent, Duration::ZERO);
    }

    #[test]
    fn a_replica_that_never_shipped_ages_from_its_first_try() {
        let start = Instant::now();
        let board = Board::default();
        board.ship("runtime", start, None);
        board.ship("runtime", start + SECOND, None);
        let all = board.replicas(start + 9 * SECOND);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].1.unsent, 9 * SECOND);
        assert!(all[0].1.failing);
    }

    #[test]
    fn each_replica_reports_its_freshness() {
        let metrics = metrics_of(|meter| {
            let board = Arc::new(Board::default());
            gauges(meter, &board);
            board.ship("runtime", Instant::now(), Some(0));
            locked(&board.watched).insert(
                "memory",
                Box::new(|| {
                    Some(Freshness {
                        shipped: 40 * SECOND,
                        pending: None,
                        unsent: 40 * SECOND,
                        failing: true,
                    })
                }),
            );
            // A replica that does not answer sends no point.
            locked(&board.watched).insert("tenant", Box::new(|| None));
        });
        assert_eq!(
            points(&metrics, "lg.replica.failing"),
            ["lg.db:memory=1", "lg.db:runtime=0"]
        );
        // An unknown count is no point, never a zero.
        assert_eq!(points(&metrics, "lg.replica.pending"), ["lg.db:runtime=0"]);
        assert_eq!(
            points(&metrics, "lg.replica.unsent.age"),
            ["lg.db:memory=40", "lg.db:runtime=0"]
        );
        assert_eq!(points(&metrics, "lg.replica.last_ship.age").len(), 2);
    }
}
