//! How the skills are used, and how their evals go.

use std::collections::BTreeSet;
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
#[cfg(feature = "skills")]
use std::time::Duration;

use opentelemetry::KeyValue;
#[cfg(feature = "skills")]
use opentelemetry::metrics::Histogram;
use opentelemetry::metrics::{Counter, Meter};

use super::locked;
#[cfg(feature = "gate")]
use crate::telemetry::Load;
#[cfg(feature = "skills")]
use crate::telemetry::Trial;

/// The label of a skill that the folder does not hold. A model can ask for
/// any name, so a free name would make a new series for each guess.
const UNKNOWN: &str = "unknown";

/// The skills of the folder.
#[derive(Debug, Default)]
struct Kept(Mutex<BTreeSet<String>>);

impl Kept {
    /// The label of the skill `name`.
    fn label(&self, name: &str) -> String {
        if locked(&self.0).contains(name) {
            name.to_owned()
        } else {
            String::from(UNKNOWN)
        }
    }
}

static KEPT: LazyLock<Arc<Kept>> = LazyLock::new(Arc::default);
static SKILLS: OnceLock<Skills> = OnceLock::new();

/// A label for `yes`. It is text, because not each backend of metrics
/// takes a label of another type.
#[cfg(feature = "skills")]
const fn yes_or_no(yes: bool) -> &'static str {
    if yes { "true" } else { "false" }
}

/// The instruments of the skills.
#[derive(Debug)]
struct Skills {
    kept: Arc<Kept>,
    loads: Counter<u64>,
    #[cfg(feature = "gate")]
    ops: Counter<u64>,
    #[cfg(feature = "skills")]
    trials: Counter<u64>,
    #[cfg(feature = "skills")]
    trial_score: Histogram<f64>,
    #[cfg(feature = "skills")]
    trial_duration: Histogram<f64>,
    #[cfg(feature = "skills")]
    verdicts: Counter<u64>,
}

impl Skills {
    fn new(meter: &Meter, kept: &Arc<Kept>) -> Self {
        kept_gauge(meter, kept);
        Self {
            kept: Arc::clone(kept),
            loads: meter
                .u64_counter("lg.skill.loads")
                .with_description("The calls of load_skill that a model made")
                .build(),
            #[cfg(feature = "gate")]
            ops: meter
                .u64_counter("lg.skill.ops")
                .with_description(
                    "The ops and ticks with a skill that the gate named or the op loaded",
                )
                .build(),
            #[cfg(feature = "skills")]
            trials: meter
                .u64_counter("lg.skill.trials")
                .with_description("The trials of the skill evals")
                .build(),
            #[cfg(feature = "skills")]
            trial_score: meter
                .f64_histogram("lg.skill.trial.score")
                .with_unit("1")
                .with_boundaries((1..=10).map(|tenth| f64::from(tenth) / 10.0).collect())
                .with_description("The score of one trial, from 0 to 1")
                .build(),
            #[cfg(feature = "skills")]
            trial_duration: meter
                .f64_histogram("lg.skill.trial.duration")
                .with_unit("s")
                .with_boundaries(super::super::otel::SECONDS.to_vec())
                .with_description("The time of one trial")
                .build(),
            #[cfg(feature = "skills")]
            verdicts: meter
                .u64_counter("lg.skill.verdicts")
                .with_description("The eval runs and improve runs of skills that ended")
                .build(),
        }
    }

    fn load(&self, name: &str) {
        self.loads
            .add(1, &[KeyValue::new("lg.skill", self.kept.label(name))]);
    }

    #[cfg(feature = "gate")]
    fn op(&self, name: &str, load: Load) {
        self.ops.add(
            1,
            &[
                KeyValue::new("lg.skill", self.kept.label(name)),
                KeyValue::new("lg.skill.routed", yes_or_no(load.routed)),
                KeyValue::new("lg.skill.loaded", yes_or_no(load.loaded)),
            ],
        );
    }

    #[cfg(feature = "skills")]
    fn trial(&self, name: &str, trial: Trial) {
        let mut labels = vec![
            KeyValue::new("lg.skill", name.to_owned()),
            KeyValue::new("lg.skill.arm", trial.arm),
        ];
        self.trial_score
            .record(f64::from(trial.score) / 1000.0, &labels);
        self.trial_duration
            .record(Duration::from_millis(trial.ms).as_secs_f64(), &labels);
        labels.push(KeyValue::new("lg.skill.ok", yes_or_no(trial.ok)));
        labels.push(KeyValue::new("lg.skill.load", trial.load));
        self.trials.add(1, &labels);
    }

    #[cfg(feature = "skills")]
    fn verdict(&self, name: &str, run: &'static str, verdict: &str) {
        self.verdicts.add(
            1,
            &[
                KeyValue::new("lg.skill", name.to_owned()),
                KeyValue::new("lg.skill.run", run),
                KeyValue::new("lg.skill.verdict", verdict.to_owned()),
            ],
        );
    }
}

/// One for each kept skill. A skill that no op loads has no other series,
/// so this one shows that it sits idle.
fn kept_gauge(meter: &Meter, kept: &Arc<Kept>) {
    let kept = Arc::clone(kept);
    let _ = meter
        .u64_observable_gauge("lg.skill.kept")
        .with_description("1 for each skill of the folder")
        .with_callback(move |gauge| {
            for name in locked(&kept.0).iter() {
                gauge.observe(1, &[KeyValue::new("lg.skill", name.clone())]);
            }
        })
        .build();
}

pub(super) fn start(meter: &Meter) {
    let _ = SKILLS.set(Skills::new(meter, &KEPT));
}

/// Sets the skills of the folder, so each one can be a label.
#[cfg(feature = "skills")]
pub fn keep_skills(names: BTreeSet<String>) {
    *locked(&KEPT.0) = names;
}

/// Records one `load_skill` call for the skill `name`.
pub fn skill_load(name: &str) {
    if let Some(skills) = SKILLS.get() {
        skills.load(name);
    }
}

/// Records what one message op or tick did with the skill `name`.
#[cfg(feature = "gate")]
pub fn skill_op(name: &str, load: Load) {
    if let Some(skills) = SKILLS.get() {
        skills.op(name, load);
    }
}

/// Records one trial of the skill `name`.
#[cfg(feature = "skills")]
pub fn skill_trial(name: &str, trial: Trial) {
    if let Some(skills) = SKILLS.get() {
        skills.trial(name, trial);
    }
}

/// Records the end of a `run` of the skill `name`, `eval` or `improve`,
/// with its `verdict`.
#[cfg(feature = "skills")]
pub fn skill_verdict(name: &str, run: &'static str, verdict: &str) {
    if let Some(skills) = SKILLS.get() {
        skills.verdict(name, run, verdict);
    }
}

#[cfg(all(test, feature = "gate"))]
mod tests {
    use super::super::testing::{metrics_of, points};
    use super::*;

    fn kept(names: &[&str]) -> Arc<Kept> {
        Arc::new(Kept(Mutex::new(
            names.iter().map(|name| (*name).to_owned()).collect(),
        )))
    }

    #[test]
    fn a_load_counts_under_a_name_of_the_folder_only() {
        let metrics = metrics_of(|meter| {
            let skills = Skills::new(meter, &kept(&["release", "triage"]));
            skills.load("release");
            skills.load("release");
            skills.load("a guess of the model");
            skills.op(
                "triage",
                Load {
                    routed: true,
                    loaded: false,
                },
            );
        });
        assert_eq!(
            points(&metrics, "lg.skill.loads"),
            ["lg.skill:release=2", "lg.skill:unknown=1"]
        );
        assert_eq!(
            points(&metrics, "lg.skill.ops"),
            ["lg.skill.loaded:false,lg.skill.routed:true,lg.skill:triage=1"]
        );
        // A kept skill that no op loads still has a series.
        assert_eq!(
            points(&metrics, "lg.skill.kept"),
            ["lg.skill:release=1", "lg.skill:triage=1"]
        );
    }

    #[test]
    fn a_trial_records_its_score_its_time_and_its_load() {
        let metrics = metrics_of(|meter| {
            let skills = Skills::new(meter, &kept(&[]));
            skills.trial(
                "release",
                Trial {
                    arm: "with",
                    score: 750,
                    ok: true,
                    ms: 1500,
                    load: "succeeded",
                },
            );
            skills.verdict("release", "eval", "gain");
        });
        assert_eq!(
            points(&metrics, "lg.skill.trial.score"),
            ["lg.skill.arm:with,lg.skill:release=0.75"]
        );
        assert_eq!(
            points(&metrics, "lg.skill.trial.duration"),
            ["lg.skill.arm:with,lg.skill:release=1.5"]
        );
        assert_eq!(
            points(&metrics, "lg.skill.trials"),
            ["lg.skill.arm:with,lg.skill.load:succeeded,lg.skill.ok:true,lg.skill:release=1"]
        );
        assert_eq!(
            points(&metrics, "lg.skill.verdicts"),
            ["lg.skill.run:eval,lg.skill.verdict:gain,lg.skill:release=1"]
        );
    }
}
