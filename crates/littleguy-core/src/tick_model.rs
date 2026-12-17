//! The tick model kernel (ADR `a-tick-runs-on-a-cheaper-model`): which
//! model an unattended call runs on, and whether the tick model fits the
//! requests of the live model.
//!
//! A heartbeat tick, a reflection and a memory pass are unattended. No
//! person waits for them, so the owner may run them on a cheaper model,
//! `[model] tick_name`. The batch API of `[model] batch` stays the first
//! choice: with both on, the batches name the tick model. So an unattended
//! call takes the batch model when batches are on, else the tick model
//! when one is set, else the live model.
//!
//! The daemon bounds each request by the window of the live model. A tick
//! model with a smaller window may refuse a long tick, so lg warns at
//! start when the tick model does not fit.
//!
//! `formal/verus/src/tick_model.rs` proves that exactly one model takes
//! each unattended call, that the tick model never takes a call while
//! batches are on, and that a fit means no request of the live window is
//! too long for the tick model. Each body between the mirror markers
//! matches the proof. `verus_mirror` fails when they drift.

/// An unattended call runs on the live model.
pub const LIVE: u8 = 0;
/// An unattended call runs on the batch model.
pub const BATCH: u8 = 1;
/// An unattended call runs on the tick model.
pub const TICK: u8 = 2;

/// The model of an unattended call: [`BATCH`] when batches are on, else
/// [`TICK`] when the owner names a tick model, else [`LIVE`].
#[must_use]
pub const fn pick(batch: bool, tick: bool) -> u8 {
    // mirror-begin pick
    if batch {
        BATCH
    } else if tick {
        TICK
    } else {
        LIVE
    }
    // mirror-end pick
}

/// Whether a tick model of `tick` tokens takes every request that the live
/// window of `live` tokens allows.
#[must_use]
pub const fn fits(live: u64, tick: u64) -> bool {
    // mirror-begin fits
    tick >= live
    // mirror-end fits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batches_win_then_the_tick_model_then_the_live_model() {
        assert_eq!(pick(true, true), BATCH);
        assert_eq!(pick(true, false), BATCH);
        assert_eq!(pick(false, true), TICK);
        assert_eq!(pick(false, false), LIVE);
    }

    #[test]
    fn a_smaller_window_does_not_fit() {
        assert!(fits(200_000, 200_000));
        assert!(fits(128_000, 200_000));
        assert!(!fits(200_000, 128_000));
        assert!(fits(0, 0));
        assert!(!fits(u64::MAX, u64::MAX - 1));
    }
}
