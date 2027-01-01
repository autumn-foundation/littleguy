//! A reflex on the past: in which tasks it would have spoken (ADR
//! `a-reflex-answers-a-move`).
//!
//! The owner and the assistant then see a rule at work before it starts.
//! The module calls no tool and no model. It reads each call as the
//! running reflex does, with the same moves and the same counts.

use crate::moves::{Move, Outcome};
use crate::reflex_rules::{Reflex, Then, fresh};

/// One past tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PastCall {
    /// Its moves, from [`crate::moves::of_call`].
    pub moves: Vec<Move>,
    /// How its script ended. `None` when it ran none, or when no rule asked
    /// for it.
    pub outcome: Option<Outcome>,
    /// The skill that it loaded, if any.
    pub loads: Option<String>,
    /// Whether it names a project whose repository is known.
    pub in_repo: bool,
}

impl PastCall {
    /// Whether `rule` can only answer the call with its result.
    #[must_use]
    pub fn needs_outcome(&self, rule: &Reflex) -> bool {
        self.moves.iter().any(|made| rule.when.waits_for(made))
    }
}

/// The first call of a task where `rule` would speak: its place in `calls`,
/// and what the call is about. `calls` are the calls of one task in their
/// order.
#[must_use]
pub fn speaks(rule: &Reflex, calls: &[PastCall]) -> Option<(usize, String)> {
    let mut met: Vec<(String, u32)> = Vec::new();
    for (at, call) in calls.iter().enumerate() {
        // The run has the skill, so the reflex has nothing more to say.
        if matches!((&rule.then, &call.loads), (Then::Skill(skill), Some(has)) if skill == has) {
            return None;
        }
        if rule.needs_repo() && !call.in_repo {
            continue;
        }
        let outcome = rule
            .when
            .needs_outcome()
            .then_some(call.outcome.as_ref())
            .flatten();
        let made = call
            .moves
            .iter()
            .filter(|made| rule.when.matches(made, outcome));
        let spoken = fresh(&rule.when, made, |subject| {
            if let Some((_, times)) = met.iter_mut().find(|(known, _)| known == subject) {
                *times = times.saturating_add(1);
                return *times;
            }
            met.push((subject.to_owned(), 1));
            1
        });
        if let Some((_, subject)) = spoken.into_iter().next() {
            return Some((at, subject));
        }
    }
    None
}

#[cfg(test)]
mod tests;
