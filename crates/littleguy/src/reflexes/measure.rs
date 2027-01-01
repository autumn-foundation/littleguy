//! Whether a reflex speaks in an op, and what the log keeps of it (ADR
//! `a-reflex-answers-a-move`).
//!
//! One op in four is held back: the reflex matches and stays silent. Each
//! reflex says what should come after its text, or what should no longer
//! come. The log counts that thing in both groups, and
//! [`littleguy_core::reflex_verdict`] compares them.

use std::sync::Arc;

use littleguy_core::reflex_rules::Reflex;
use littleguy_core::reflex_verdict::{
    Act, Arms, HOLD_OUT, Switch, Verdict, act, held_back, needs_verdict, verdict,
};
use littleguy_stores::SqliteStores;
use littleguy_stores::reflex_log::{Said, Standing};

/// A reflex as the log knows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Measured<'a> {
    /// Its name.
    pub name: &'a str,
    /// The version of its rule. A new version gets its own measure.
    pub version: u32,
    /// Whether the thing that the log counts should come. Else it should
    /// stay away.
    pub wants_it: bool,
}

/// The index reflex that is built in. Raise its version when its text
/// changes.
#[cfg(feature = "index-reflex")]
pub const INDEX: Measured<'static> = Measured {
    name: "index",
    version: 1,
    wants_it: false,
};

/// The version of `reflex`: a hash of everything that it does.
#[must_use]
pub fn version(reflex: &Reflex) -> u32 {
    let hash = crate::fnv::fnv1a(&reflex.words());
    u32::try_from(hash >> 32).unwrap_or_default()
}

impl<'a> Measured<'a> {
    /// `reflex` with its [`version`].
    #[must_use]
    pub const fn of(reflex: &'a Reflex, version: u32) -> Self {
        Self {
            name: reflex.name.as_str(),
            version,
            wants_it: reflex.expect.wants_it(),
        }
    }

    /// The arms of `standing`, which count the ops that went as the reflex
    /// expects. The log counts the ops where the thing never came.
    #[must_use]
    pub const fn arms(&self, standing: &Standing) -> Arms {
        if self.wants_it {
            standing.arms.turned()
        } else {
            standing.arms
        }
    }
}

/// The measure of the reflexes.
#[derive(Clone)]
pub struct Measure {
    /// `None` in a daemon with no stores. A reflex then always speaks.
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

    /// Counts the thing that `reflex` looks for, in `run`. Only a thing
    /// after a text counts.
    pub fn came(&self, reflex: &Measured<'_>, run: &str) {
        let Some(stores) = &self.stores else { return };
        let noted = stores
            .reflex_so_far(reflex.name, reflex.version, run)
            .and_then(|(_, texts)| {
                if texts.own == 0 {
                    return Ok(());
                }
                stores.reflex_came_later(reflex.name, run)
            });
        if let Err(error) = noted {
            tracing::warn!(%error, reflex = reflex.name, "the reflex log took no later call");
        }
    }

    /// What `reflex` does with a match in `run`. `before` counts the texts
    /// of this call that the log does not hold yet.
    ///
    /// The reflex rests when the log does not answer, because the owner can
    /// have turned it off.
    #[must_use]
    pub fn act(&self, reflex: &Measured<'_>, run: &str, before: u32) -> Act {
        let Some(stores) = &self.stores else {
            return act(Switch::Kept, verdict(Arms::default()), false, false, before);
        };
        let read = stores
            .reflex_so_far(reflex.name, reflex.version, run)
            .and_then(|(switch, texts)| {
                // The verdict counts each op of the log, so it comes last.
                if !needs_verdict(switch, texts.all.saturating_add(before)) {
                    return Ok((switch, Verdict::Measuring, texts));
                }
                // One read gives all three, so a switch that the owner turns
                // in between never meets the numbers from before it.
                stores
                    .reflex_in_run(reflex.name, reflex.version, run, now_ms())
                    .map(|(standing, texts)| {
                        (standing.switch, verdict(reflex.arms(&standing)), texts)
                    })
            });
        let (switch, verdict, texts) = match read {
            Ok(read) => read,
            Err(error) => {
                tracing::warn!(%error, "the reflex log did not answer");
                return Act::Rest;
            }
        };
        let held = switch != Switch::Kept && held(reflex.name, run);
        act(
            switch,
            verdict,
            held,
            // Each reflex keeps the subjects of a run itself.
            false,
            texts.all.saturating_add(before),
        )
    }

    /// Records a text of `chars` characters that `run` got from `reflex`, or
    /// that `act` held back.
    pub fn said(&self, reflex: &Measured<'_>, run: &str, act: Act, chars: usize) {
        let Some(stores) = &self.stores else { return };
        let held = act == Act::Hold;
        let said = Said {
            at_ms: now_ms(),
            reflex: reflex.name,
            version: reflex.version,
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

/// Whether `reflex` is held back in `run`. A retry of the op gets the same
/// answer, and each reflex holds back other ops.
fn held(reflex: &str, run: &str) -> bool {
    let hash = crate::fnv::fnv1a(&format!("{reflex}\n{run}"));
    // The low bits of this hash depend on the low bits of the text only.
    held_back(hash ^ (hash >> 32), HOLD_OUT)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    const fn reflex(wants_it: bool) -> Measured<'static> {
        Measured {
            name: "index",
            version: 7,
            wants_it,
        }
    }

    /// The first runs `r0`, `r1`, ... of each arm of `reflex`: shown, then
    /// held back.
    pub fn runs(reflex: &str, shown: usize, back: usize) -> (Vec<String>, Vec<String>) {
        let of = |arm: bool, most: usize| {
            (0..)
                .map(|n| format!("r{n}"))
                .filter(|run| held(reflex, run) == arm)
                .take(most)
                .collect()
        };
        (of(false, shown), of(true, back))
    }

    #[test]
    fn about_one_run_in_four_is_held_back() {
        let back = |reflex| {
            (0..4_000)
                .filter(|n| held(reflex, &format!("run-{n}")))
                .count()
        };
        for reflex in ["index", "linker-fails"] {
            assert!((900..1_100).contains(&back(reflex)), "{}", back(reflex));
        }
    }

    #[test]
    fn with_no_stores_a_reflex_always_speaks() {
        let measure = Measure::new(None);
        for n in 0..20 {
            assert_eq!(measure.act(&reflex(false), &format!("r{n}"), 0), Act::Speak);
        }
        assert_eq!(measure.act(&reflex(false), "r1", 3), Act::Rest);
        measure.came(&reflex(false), "r1");
        measure.said(&reflex(false), "r1", Act::Speak, 4);
    }

    #[test]
    fn an_op_gets_three_texts_at_most_and_the_switch_wins() {
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        let measure = Measure::new(Some(Arc::clone(&stores)));
        let reflex = reflex(false);
        let (shown, back) = runs("index", 1, 1);
        let other = Measured {
            name: "other",
            ..reflex
        };
        // The texts of each reflex count.
        for one in [&reflex, &other, &reflex] {
            assert_eq!(measure.act(&reflex, &shown[0], 0), Act::Speak);
            measure.said(one, &shown[0], Act::Speak, 10);
        }
        assert_eq!(measure.act(&reflex, &shown[0], 0), Act::Rest);
        assert_eq!(measure.act(&reflex, &back[0], 0), Act::Hold);
        stores.set_reflex("index", Switch::Kept).unwrap();
        assert_eq!(measure.act(&reflex, &back[0], 0), Act::Speak);
        assert_eq!(measure.act(&reflex, &back[0], 3), Act::Rest);
        stores.set_reflex("index", Switch::Off).unwrap();
        assert_eq!(measure.act(&reflex, &back[0], 0), Act::Rest);
    }

    #[test]
    fn a_text_that_changes_nothing_goes_quiet() {
        for wants_it in [false, true] {
            let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
            let measure = Measure::new(Some(Arc::clone(&stores)));
            let reflex = reflex(wants_it);
            let (shown, back) = runs("index", 21, 20);
            for (run, held) in shown[1..]
                .iter()
                .map(|run| (run, false))
                .chain(back.iter().map(|run| (run, true)))
            {
                stores
                    .record_reflex(&Said {
                        at_ms: 0,
                        reflex: reflex.name,
                        version: reflex.version,
                        run,
                        held,
                        chars: 1,
                    })
                    .unwrap();
            }
            assert_eq!(measure.act(&reflex, &shown[0], 0), Act::Rest);
            // The thing comes in the group that the reflex wants it in, and
            // in no other: it works.
            for run in if wants_it { &shown[1..] } else { &back[..] } {
                measure.came(&reflex, run);
            }
            assert_eq!(measure.act(&reflex, &shown[0], 0), Act::Speak);
        }
    }

    /// What `reflex` did before it skipped the count: each call counted the
    /// log, also when no verdict could change the act.
    fn act_with_a_count(
        stores: &SqliteStores,
        reflex: &Measured<'_>,
        run: &str,
        before: u32,
    ) -> Act {
        let (standing, texts) = stores
            .reflex_in_run(reflex.name, reflex.version, run, now_ms())
            .unwrap();
        act(
            standing.switch,
            verdict(reflex.arms(&standing)),
            standing.switch != Switch::Kept && held(reflex.name, run),
            false,
            texts.all.saturating_add(before),
        )
    }

    /// The rows of the log as the owner reads them: the standing of each
    /// reflex and version.
    fn standings(stores: &SqliteStores) -> Vec<Standing> {
        ["index", "other"]
            .into_iter()
            .flat_map(|name| [7, 8].map(|version| (name, version)))
            .map(|(name, version)| stores.reflex_standing(name, version, now_ms()).unwrap())
            .collect()
    }

    proptest::proptest! {
        /// Each row is a run, whether `other` or an older version wrote it,
        /// its count of texts, whether the thing came later and whether it
        /// is young.
        #[test]
        fn a_reflex_acts_as_it_did_with_a_count_each_time(
            rows in proptest::collection::vec(
                (0..60_u32, 0..8_u8, 1..3_u8, 0..3_u8, 0..8_u8),
                0..120,
            ),
            position in 0..3_usize,
            before in 0..5_u32,
            wants_it: bool,
        ) {
            let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
            let again = Arc::new(SqliteStores::open_in_memory().unwrap());
            let measure = Measure::new(Some(Arc::clone(&stores)));
            let reflex = reflex(wants_it);
            for (stores, by_count) in [(&stores, false), (&again, true)] {
                stores.set_reflex(reflex.name, Switch::ALL[position]).unwrap();
                for &(run, whose, texts, later, young) in &rows {
                    let run = format!("r{run}");
                    let said = Said {
                        at_ms: if young == 0 { now_ms() } else { 0 },
                        reflex: if whose == 0 { "other" } else { reflex.name },
                        version: if whose == 1 { 8 } else { reflex.version },
                        run: &run,
                        held: held(reflex.name, &run),
                        chars: 3,
                    };
                    for _ in 0..texts {
                        stores.record_reflex(&said).unwrap();
                    }
                    for _ in 0..later {
                        if !by_count {
                            measure.came(&reflex, &run);
                            continue;
                        }
                        let (_, texts) = stores
                            .reflex_in_run(reflex.name, reflex.version, &run, now_ms())
                            .unwrap();
                        if texts.own > 0 {
                            stores.reflex_came_later(reflex.name, &run).unwrap();
                        }
                    }
                }
            }
            proptest::prop_assert_eq!(standings(&stores), standings(&again));
            // Run 60 has no row.
            for run in (0..=60).map(|n| format!("r{n}")) {
                proptest::prop_assert_eq!(
                    measure.act(&reflex, &run, before),
                    act_with_a_count(&stores, &reflex, &run, before)
                );
            }
        }
    }
}
