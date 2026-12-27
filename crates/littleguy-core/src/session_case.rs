//! The rules of a session case (ADR `skill-cases-come-from-real-work`).
//!
//! A session case is an eval case that littleguy makes from a real message
//! of the owner. A model drafts it. Code decides here whether it holds, and
//! no rule asks a model:
//!
//! - The checks agree with what happened ([`check`]). The reply that the
//!   owner corrected must miss full credit, and the reply that the owner
//!   accepted must get it.
//! - A correction shows the words of the owner. Its quote is in the next
//!   message, and each `contains` check is in what the owner wrote.
//! - The task stands on the conversation before the reply. It brings no
//!   number, link or name of its own, and it does not give the answer away.
//! - No text of the case holds a secret.
//!
//! [`side`] puts each case on one side, train or held out. Two cases that
//! share a check text are always on the same side. So an edit that writes
//! the text of a train case into a skill cannot win a held-out case with it.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::coach::{is_literal, tokens};
use crate::prompt_gate::Side;
use crate::quote;
use crate::skill_gate::{self, Check, EvalCase, FULL};

/// The most live session cases that one skill or one draft keeps, the
/// newest ones.
pub const MAX_KEPT: usize = 20;

/// What the owner said of the reply behind a case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// The owner corrected the reply. The checks hold what the owner asked
    /// for.
    Correction,
    /// The owner went on with no correction. The checks guard what works.
    Accepted,
}

impl Kind {
    /// The name that the store and the pages use.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Correction => "correction",
            Self::Accepted => "accepted",
        }
    }

    /// The kind named `label`, if any.
    #[must_use]
    pub fn from_label(label: &str) -> Option<Self> {
        [Self::Correction, Self::Accepted]
            .into_iter()
            .find(|kind| kind.label() == label)
    }
}

/// What happened around one message of the owner.
#[derive(Debug, Clone, Copy)]
pub struct Recorded<'a> {
    /// The messages before it in the conversation that the drafter read.
    pub earlier: &'a [&'a str],
    /// The message.
    pub message: &'a str,
    /// The reply to it.
    pub reply: &'a str,
    /// The next message of the owner.
    pub next: &'a str,
}

/// A case as the model drafted it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drafted {
    /// What the owner said of the reply.
    pub kind: Kind,
    /// The task and its checks.
    pub case: EvalCase,
    /// The words that correct the reply. An accepted reply has none.
    pub quote: Option<String>,
}

/// Why a drafted case does not hold. No reason repeats a text of the case,
/// because the log keeps the reason.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    /// The case is no eval case.
    #[error("{0}")]
    Shape(String),
    /// The reply that the owner corrected gets full credit.
    #[error("the checks pass the reply that the owner corrected")]
    PassesTheWrongReply,
    /// The reply that the owner accepted misses full credit.
    #[error("the checks fail the reply that the owner accepted")]
    FailsTheRightReply,
    /// The next message does not hold the quote.
    #[error("the quote is not in the next message of the owner")]
    QuoteNotSaid,
    /// A `contains` check of a correction is not in the words of the owner.
    #[error("check {0} asks for text that the owner did not write")]
    CheckNotSaid(usize),
    /// The task brings a number, a link or a name.
    #[error("the task brings a number, a link or a name that the conversation lacks")]
    TaskBrings,
    /// The task holds the text that a check asks for.
    #[error("the task gives away the text of check {0}")]
    GivesAway(usize),
    /// A text of the case holds a secret.
    #[error("the case holds a secret of the config")]
    Secret,
}

/// Whether `text` occurs in one of `sources`, in any case, after
/// [`quote::fold`].
fn says(sources: &[&str], text: &str) -> bool {
    let text = quote::fold(text).to_lowercase();
    !text.is_empty()
        && sources
            .iter()
            .any(|source| quote::fold(source).to_lowercase().contains(&text))
}

/// The place, from 1, of the first `contains` check of `checks` whose text
/// `fails`.
fn first_contains(checks: &[Check], fails: impl Fn(&str) -> bool) -> Option<usize> {
    checks
        .iter()
        .enumerate()
        .find_map(|(at, check)| match check {
            Check::Contains(text) if fails(text) => Some(at + 1),
            Check::Contains(_) | Check::Absent(_) => None,
        })
}

/// Checks that `drafted` holds against what happened, and that it holds
/// none of `secrets`.
///
/// # Errors
///
/// Returns the first rule that the case breaks.
pub fn check(
    drafted: &Drafted,
    recorded: &Recorded<'_>,
    secrets: &[String],
) -> Result<(), Refusal> {
    let case = &drafted.case;
    if let Some(reason) = skill_gate::refusal("a session case", std::slice::from_ref(case)) {
        return Err(Refusal::Shape(reason));
    }
    let texts = case
        .checks
        .iter()
        .map(|check| {
            let (Check::Contains(text) | Check::Absent(text)) = check;
            text.as_str()
        })
        .chain([case.task.as_str()])
        .chain(case.differs.as_deref())
        .chain(drafted.quote.as_deref());
    for text in texts {
        if secrets.iter().any(|secret| text.contains(secret.as_str())) {
            return Err(Refusal::Secret);
        }
    }
    let full = case.score(recorded.reply, true) >= FULL;
    match drafted.kind {
        Kind::Correction => {
            if full {
                return Err(Refusal::PassesTheWrongReply);
            }
            let said = drafted
                .quote
                .as_deref()
                .and_then(|words| quote::said(recorded.next, words));
            if said.is_none() {
                return Err(Refusal::QuoteNotSaid);
            }
            let owner = [recorded.message, recorded.next];
            if let Some(at) = first_contains(&case.checks, |text| !says(&owner, text)) {
                return Err(Refusal::CheckNotSaid(at));
            }
        }
        Kind::Accepted if !full => return Err(Refusal::FailsTheRightReply),
        Kind::Accepted => {}
    }
    // The reply and the next message are the answer to the task. So the
    // task may only hold what the conversation held before them.
    let before: Vec<&str> = recorded
        .earlier
        .iter()
        .copied()
        .chain([recorded.message])
        .collect();
    let known: BTreeSet<String> = before.iter().flat_map(|text| tokens(text)).collect();
    if tokens(&case.task)
        .iter()
        .any(|word| is_literal(word) && !known.contains(word))
    {
        return Err(Refusal::TaskBrings);
    }
    if let Some(at) = first_contains(&case.checks, |text| {
        says(&[&case.task], text) && !says(&before, text)
    }) {
        return Err(Refusal::GivesAway(at));
    }
    Ok(())
}

/// The check texts of `checks` as [`side`] compares them.
fn check_texts(checks: &[Check]) -> BTreeSet<String> {
    checks
        .iter()
        .map(|check| {
            let (Check::Contains(text) | Check::Absent(text)) = check;
            quote::fold(text).to_lowercase()
        })
        .collect()
}

/// The sides of the cases of `others` that share a check text with
/// `checks`: whether one is train, and whether one is held out.
fn shared(checks: &[Check], others: &[(Side, Vec<Check>)]) -> (bool, bool) {
    let texts = check_texts(checks);
    let on = |wanted: Side| {
        others
            .iter()
            .any(|(side, other)| *side == wanted && !texts.is_disjoint(&check_texts(other)))
    };
    (on(Side::Train), on(Side::HeldOut))
}

/// The side of a new case from the message `message`, beside `others`.
///
/// A hash of the message id gives the side. A case that shares a check
/// text with another one takes its side. `None` when it shares a text with
/// both sides, so the case cannot join.
#[must_use]
pub fn side(message: &str, checks: &[Check], others: &[(Side, Vec<Check>)]) -> Option<Side> {
    match shared(checks, others) {
        (true, true) => None,
        (true, false) => Some(Side::Train),
        (false, true) => Some(Side::HeldOut),
        (false, false) => Some(Side::of(message)),
    }
}

/// Whether a case on `own` with `checks` may stay on its side beside
/// `others`.
///
/// The cases of a draft move to its skill at the accept. A case never
/// changes side, so one that shares a check text with the other side goes.
#[must_use]
pub fn keeps_side(own: Side, checks: &[Check], others: &[(Side, Vec<Check>)]) -> bool {
    let (train, held_out) = shared(checks, others);
    match own {
        Side::Train => !held_out,
        Side::HeldOut => !train,
    }
}

#[cfg(test)]
mod tests;
