//! How the assistant learns: the council, the refine runs, the reflections
//! and the skill drafts (ADR `telemetry-of-the-learning-loop`).
//!
//! Each label is one of a few fixed words. The name, the id and the text of
//! a proposal stay out.

use std::sync::OnceLock;

use opentelemetry::KeyValue;
use opentelemetry::metrics::{Counter, Meter};

static LEARNING: OnceLock<Learning> = OnceLock::new();

/// The instruments of the learning loop.
#[derive(Debug)]
struct Learning {
    #[cfg(feature = "council")]
    decisions: Counter<u64>,
    #[cfg(feature = "council")]
    votes: Counter<u64>,
    #[cfg(feature = "refine")]
    refine_runs: Counter<u64>,
    #[cfg(feature = "reflection")]
    reflections: Counter<u64>,
    #[cfg(feature = "skills")]
    skill_proposals: Counter<u64>,
}

impl Learning {
    fn new(meter: &Meter) -> Self {
        let counter = |name: &'static str, what: &'static str| {
            meter.u64_counter(name).with_description(what).build()
        };
        Self {
            #[cfg(feature = "council")]
            decisions: counter(
                "lg.council.decisions",
                "The proposals that the council decided",
            ),
            #[cfg(feature = "council")]
            votes: counter("lg.council.votes", "The votes of the council members"),
            #[cfg(feature = "refine")]
            refine_runs: counter("lg.refine.runs", "The refine runs that ended"),
            #[cfg(feature = "reflection")]
            reflections: counter(
                "lg.reflections",
                "The reflections by step, and the passes that led to none",
            ),
            #[cfg(feature = "skills")]
            skill_proposals: counter("lg.skill.proposals", "The calls of propose_skill"),
        }
    }

    /// One decision on a proposal of `kind`.
    #[cfg(feature = "council")]
    fn decision(&self, kind: &'static str, outcome: &'static str) {
        self.decisions
            .add(1, &[KeyValue::new("lg.proposal", kind), ended(outcome)]);
    }

    /// One `vote` on a proposal of `kind`.
    #[cfg(feature = "council")]
    fn vote(&self, kind: &'static str, vote: &'static str) {
        self.votes.add(
            1,
            &[
                KeyValue::new("lg.proposal", kind),
                KeyValue::new("lg.vote", vote),
            ],
        );
    }
}

/// The label for how something ended.
fn ended(outcome: &'static str) -> KeyValue {
    KeyValue::new("lg.outcome", outcome)
}

pub(super) fn start(meter: &Meter) {
    let _ = LEARNING.set(Learning::new(meter));
}

/// Records one decision of the council on a proposal of `kind`.
#[cfg(feature = "council")]
pub fn council_decision(kind: &'static str, outcome: &'static str) {
    if let Some(learning) = LEARNING.get() {
        learning.decision(kind, outcome);
    }
}

/// Records one `vote` on a proposal of `kind`: `accept`, `decline` or
/// `failed`.
#[cfg(feature = "council")]
pub fn council_vote(kind: &'static str, vote: &'static str) {
    if let Some(learning) = LEARNING.get() {
        learning.vote(kind, vote);
    }
}

/// Records the end of one refine run: `stored`, `kept` or `failed`.
#[cfg(feature = "refine")]
pub fn refine_run(outcome: &'static str) {
    if let Some(learning) = LEARNING.get() {
        learning.refine_runs.add(1, &[ended(outcome)]);
    }
}

/// Records a step of a reflection: `planned`, `ran`, `nothing_learned` or
/// `pass_failed`.
#[cfg(feature = "reflection")]
pub fn reflection(outcome: &'static str) {
    if let Some(learning) = LEARNING.get() {
        learning.reflections.add(1, &[ended(outcome)]);
    }
}

/// Records one `propose_skill` call: `drafted` or `refused`.
#[cfg(feature = "skills")]
pub fn skill_proposal(outcome: &'static str) {
    if let Some(learning) = LEARNING.get() {
        learning.skill_proposals.add(1, &[ended(outcome)]);
    }
}

#[cfg(all(test, feature = "council", feature = "reflection"))]
mod tests {
    use super::super::testing::{metrics_of, points};
    use super::*;

    #[test]
    fn each_counter_carries_its_words_only() {
        let metrics = metrics_of(|meter| {
            let learning = Learning::new(meter);
            learning.vote("skill", "accept");
            learning.vote("skill", "accept");
            learning.vote("skill", "failed");
            learning.decision("skill", "accepted");
            learning.refine_runs.add(1, &[ended("kept")]);
            learning.reflections.add(1, &[ended("planned")]);
            learning.reflections.add(1, &[ended("ran")]);
            learning.skill_proposals.add(1, &[ended("refused")]);
        });
        assert_eq!(
            points(&metrics, "lg.council.votes"),
            [
                "lg.proposal:skill,lg.vote:accept=2",
                "lg.proposal:skill,lg.vote:failed=1"
            ]
        );
        assert_eq!(
            points(&metrics, "lg.council.decisions"),
            ["lg.outcome:accepted,lg.proposal:skill=1"]
        );
        assert_eq!(points(&metrics, "lg.refine.runs"), ["lg.outcome:kept=1"]);
        assert_eq!(
            points(&metrics, "lg.reflections"),
            ["lg.outcome:planned=1", "lg.outcome:ran=1"]
        );
        assert_eq!(
            points(&metrics, "lg.skill.proposals"),
            ["lg.outcome:refused=1"]
        );
    }
}
