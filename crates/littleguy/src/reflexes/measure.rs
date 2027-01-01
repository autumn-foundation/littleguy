//! Whether the index reflex speaks in an op, and what the log keeps of it
//! (ADR `a-reflex-answers-a-move`).
//!
//! One op in four is held back: the reflex matches and stays silent. A
//! good text makes the next search for a name in the same op needless. So
//! the log counts the later searches of both groups, and
//! [`littleguy_core::reflex_verdict`] compares them.

use std::sync::Arc;

use littleguy_core::reflex_verdict::{Act, HOLD_OUT, Switch, act, held_back, verdict};
use littleguy_stores::SqliteStores;
use littleguy_stores::reflex_log::Said;

/// The name of the index reflex.
pub const NAME: &str = "index";

/// The version of its text. Raise it when the text changes, so the new
/// text gets its own measure.
pub const VERSION: u32 = 1;

/// The measure of the index reflex.
#[derive(Clone)]
pub struct Measure {
    /// `None` in a daemon with no stores. The reflex then always speaks.
    stores: Option<Arc<SqliteStores>>,
}

impl std::fmt::Debug for Measure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Measure")
            .field("stores", &self.stores.is_some())
            .finish()
    }
}

impl Measure {
    /// The measure with its log in `stores`.
    #[must_use]
    pub const fn new(stores: Option<Arc<SqliteStores>>) -> Self {
        Self { stores }
    }

    /// What the reflex does with a search for a name in `run`. The search
    /// also counts as a later one of an earlier text in the run.
    ///
    /// The reflex rests when the log does not answer, because the owner can
    /// have turned it off.
    #[must_use]
    pub fn search(&self, run: &str) -> Act {
        let Some(stores) = &self.stores else {
            return Act::Speak;
        };
        let read = stores.reflex_in_run(NAME, VERSION, run, now_ms());
        let (standing, texts) = match read {
            Ok(read) => read,
            Err(error) => {
                tracing::warn!(%error, "the reflex log did not answer");
                return Act::Rest;
            }
        };
        if texts > 0
            && let Err(error) = stores.reflex_came_later(NAME, run)
        {
            tracing::warn!(%error, "the reflex log did not take a later search");
        }
        let held = standing.switch != Switch::Kept && held(run);
        act(
            standing.switch,
            verdict(standing.arms),
            held,
            // The index keeps the names that a run asked about.
            false,
            texts,
        )
    }

    /// Records a text of `chars` characters that `run` got, or that `act`
    /// held back.
    pub fn said(&self, run: &str, act: Act, chars: usize) {
        let Some(stores) = &self.stores else { return };
        let held = act == Act::Hold;
        let said = Said {
            at_ms: now_ms(),
            reflex: NAME,
            version: VERSION,
            run,
            held,
            chars: if held { 0 } else { chars },
        };
        if let Err(error) = stores.record_reflex(&said) {
            tracing::warn!(%error, "the reflex log did not take a text");
        }
    }
}

/// The time in epoch milliseconds.
fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

/// Whether `run` is one of the ops that are held back. A retry of the op
/// gets the same answer.
fn held(run: &str) -> bool {
    let hash = crate::fnv::fnv1a(&format!("{NAME}\n{run}"));
    // The low bits of this hash depend on the low bits of the text only.
    held_back(hash ^ (hash >> 32), HOLD_OUT)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// The first runs `r0`, `r1`, ... of each arm: shown, then held back.
    pub fn runs(shown: usize, back: usize) -> (Vec<String>, Vec<String>) {
        let of = |arm: bool, most: usize| {
            (0..)
                .map(|n| format!("r{n}"))
                .filter(|run| held(run) == arm)
                .take(most)
                .collect()
        };
        (of(false, shown), of(true, back))
    }

    #[test]
    fn about_one_run_in_four_is_held_back() {
        let back = (0..4_000).filter(|n| held(&format!("run-{n}"))).count();
        assert!((900..1_100).contains(&back), "{back}");
    }

    #[test]
    fn with_no_stores_the_reflex_always_speaks() {
        let measure = Measure::new(None);
        for n in 0..20 {
            assert_eq!(measure.search(&format!("r{n}")), Act::Speak);
        }
        measure.said("r1", Act::Speak, 4);
    }

    #[test]
    fn an_op_gets_three_texts_at_most_and_the_switch_wins() {
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        let measure = Measure::new(Some(Arc::clone(&stores)));
        let (shown, back) = runs(1, 1);
        for _ in 0..3 {
            assert_eq!(measure.search(&shown[0]), Act::Speak);
            measure.said(&shown[0], Act::Speak, 10);
        }
        assert_eq!(measure.search(&shown[0]), Act::Rest);
        assert_eq!(measure.search(&back[0]), Act::Hold);
        stores.set_reflex(NAME, Switch::Kept).unwrap();
        assert_eq!(measure.search(&back[0]), Act::Speak);
        stores.set_reflex(NAME, Switch::Off).unwrap();
        assert_eq!(measure.search(&back[0]), Act::Rest);
    }

    #[test]
    fn a_text_that_changes_nothing_goes_quiet() {
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        let measure = Measure::new(Some(Arc::clone(&stores)));
        let (shown, back) = runs(21, 20);
        for (run, held) in shown[1..]
            .iter()
            .map(|run| (run, false))
            .chain(back.iter().map(|run| (run, true)))
        {
            stores
                .record_reflex(&Said {
                    at_ms: 0,
                    reflex: NAME,
                    version: VERSION,
                    run,
                    held,
                    chars: 1,
                })
                .unwrap();
        }
        assert_eq!(measure.search(&shown[0]), Act::Rest);
        // The held ops search again, and the others do not: it works.
        for run in &back {
            stores.reflex_came_later(NAME, run).unwrap();
        }
        assert_eq!(measure.search(&shown[0]), Act::Speak);
    }
}
