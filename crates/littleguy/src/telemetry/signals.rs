//! The signals beside the calls: skills, replicas and saturation (ADR
//! `the-four-golden-signals`).
//!
//! A counter or a histogram records at once. A gauge reads its state when
//! the exporter asks, so a value never goes out older than it is.

use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use opentelemetry::KeyValue;
use opentelemetry::metrics::{Counter, Meter};

#[cfg(any(feature = "refine", feature = "reflection"))]
pub mod learning;
#[cfg(feature = "durability")]
pub mod replicas;
pub mod saturation;
pub mod skills;

static LOOP_ERRORS: OnceLock<Counter<u64>> = OnceLock::new();

/// Starts the signals on `meter`.
pub(super) fn start(meter: &Meter) {
    #[cfg(any(feature = "refine", feature = "reflection"))]
    learning::start(meter);
    skills::start(meter);
    #[cfg(feature = "durability")]
    replicas::start(meter);
    saturation::start(meter);
    let _ = LOOP_ERRORS.set(
        meter
            .u64_counter("lg.loop.errors")
            .with_description("The passes of the loop that failed")
            .build(),
    );
}

/// Records one pass of the loop, of `kind`, that failed.
pub fn loop_error(kind: &'static str) {
    if let Some(errors) = LOOP_ERRORS.get() {
        errors.add(1, &[KeyValue::new("lg.job", kind)]);
    }
}

fn locked<T: ?Sized>(state: &Mutex<T>) -> MutexGuard<'_, T> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
pub mod testing;
