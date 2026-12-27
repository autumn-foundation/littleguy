//! The search for an edit that passes the train cases (ADR
//! `a-kept-skill-improves`).
//!
//! The run takes one cause at a time. A failed edit goes back to the model
//! with its trials, and the model writes another edit for the same cause or
//! drops the cause. A cause ends at a pass, at a drop or after its tries.
//! Each step is saved, so a restart goes on at the next one.

use anyhow::Result;
use littleguy_core::prompt_gate::{self, Side};
use littleguy_core::skill_gate::FULL;
use serde::{Deserialize, Serialize};

use super::subject::Edit;
use super::{
    ArmText, BASE, Candidate, Flow, Hypothesis, Kind, MAX_SURVIVORS, Report, Step, Verdict, mean,
};

/// The edits of one cause in a run on the prompt.
pub const PROMPT_TRIES: u32 = 3;

/// The most trials that a brief for an edit shows.
const SHOWN: usize = 5;

/// How many edits the search writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bounds {
    /// The edits of the run.
    pub edits: u32,
    /// The edits of one cause.
    pub tries: u32,
}

/// A cause that got no more edits, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dropped {
    /// The hypothesis, by index.
    pub hypothesis: usize,
    /// Why.
    pub reason: String,
}

/// The next step of a search.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// Run the edit with this index on the train cases.
    Screen(usize),
    /// Write an edit for the cause with this index.
    Write(usize),
    /// Two edits passed, no cause is left or no edit is.
    Done,
}

/// `n` as a `u32`.
fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// The next step after `report`, from the report alone.
pub fn next(report: &Report, bounds: Bounds) -> Next {
    let tried = |candidate: &Candidate| candidate.train_mean.is_some();
    if let Some(n) = report.candidates.iter().position(|found| !tried(found)) {
        return Next::Screen(n);
    }
    let passed = report.candidates.iter().filter(|found| found.passed);
    if passed.count() >= MAX_SURVIVORS || count(report.candidates.len()) >= bounds.edits {
        return Next::Done;
    }
    let open = |n: usize, cause: &Hypothesis| {
        let edits = || {
            let of_cause = move |found: &&Candidate| found.hypothesis == Some(n);
            report.candidates.iter().filter(of_cause)
        };
        cause.kind != Kind::Knowledge
            && !report.dropped.iter().any(|gone| gone.hypothesis == n)
            && !edits().any(|found| found.passed)
            && count(edits().count()) < bounds.tries
    };
    report
        .hypotheses
        .iter()
        .enumerate()
        .find(|(n, cause)| open(*n, cause))
        .map_or(Next::Done, |(n, _)| Next::Write(n))
}

impl Step<'_> {
    /// Writes and screens edits until two pass, or no cause or edit is
    /// left.
    pub(super) async fn search(&mut self, base: &ArmText) -> Result<Option<Flow>> {
        loop {
            match next(&self.report, self.bounds) {
                Next::Screen(n) => {
                    if let Some(flow) = self.screen(n, base).await? {
                        return Ok(Some(flow));
                    }
                }
                Next::Write(n) => {
                    // An edit costs a model call, so the switch counts here
                    // too.
                    if self.moved(&(self.fresh)()) {
                        return Ok(Some(Flow::Stop));
                    }
                    self.write(n, base).await?;
                }
                Next::Done => break,
            }
            if !self.save()? {
                return Ok(Some(Flow::Stop));
            }
        }
        self.report.screened = true;
        self.save()?;
        if !self.report.candidates.is_empty() {
            return Ok(None);
        }
        let mut causes = self.report.hypotheses.iter();
        let note = if causes.all(|cause| cause.kind == Kind::Knowledge) {
            "every cause is knowledge: teach it as a memory fact, not a prompt rule"
        } else {
            "the proposer wrote no edit"
        };
        Ok(Some(Flow::end(Verdict::NoGain.label(), note)))
    }

    /// Asks for one edit for the cause `n`, or drops the cause.
    async fn write(&mut self, n: usize, base: &ArmText) -> Result<()> {
        let Some(cause) = self.report.hypotheses.get(n).cloned() else {
            return Ok(());
        };
        let evidence = self.evidence(n, &cause)?;
        let edit = self.subject.edit(&base.overlay, &evidence, cause.kind);
        let reason = match edit.await {
            Ok(Edit::Text(edit)) => {
                let text = ArmText {
                    chars: self.subject.chars(&edit)?,
                    overlay: edit,
                };
                self.report.candidates.push(Candidate {
                    arm: format!("c{}", self.report.candidates.len()),
                    hypothesis: Some(n),
                    text,
                    train_mean: None,
                    passed: false,
                    stopped_early: false,
                });
                return Ok(());
            }
            Ok(Edit::Drop(reason)) => reason,
            Err(error) => {
                tracing::warn!(error = %format!("{error:#}"), cause = %cause.label, "an edit was not written");
                String::from("no valid edit was written")
            }
        };
        self.report.dropped.push(Dropped {
            hypothesis: n,
            reason,
        });
        Ok(())
    }

    /// What an edit for the cause `n` reads: the cause, the trials that show
    /// it and the last edit for it, which failed.
    fn evidence(&self, n: usize, cause: &Hypothesis) -> Result<String> {
        let shown: Vec<serde_json::Value> = self
            .worst()
            .iter()
            .filter(|(label, _)| cause.trials.is_empty() || cause.trials.contains(label))
            .take(SHOWN)
            .map(|(label, trial)| self.trial_brief(label, trial, false))
            .collect();
        let mut text = format!(
            "Cause ({kind}): {label}\n{cause}\n\nFailed trials:\n{trials}",
            kind = serde_json::to_string(&cause.kind)?.trim_matches('"'),
            label = cause.label,
            cause = cause.cause,
            trials = serde_json::to_string_pretty(&shown)?,
        );
        let last = self.report.candidates.iter().rev();
        if let Some(last) = last.into_iter().find(|found| found.hypothesis == Some(n)) {
            text.push_str(&self.failed(last)?);
        }
        Ok(text)
    }

    /// The failed edit `last` and its lowest trials, with the question that
    /// each new try answers.
    fn failed(&self, last: &Candidate) -> Result<String> {
        let mut trials: Vec<_> = self
            .done
            .iter()
            .filter(|trial| trial.arm == last.arm && trial.side == Side::Train.label())
            .collect();
        trials.sort_by_key(|trial| trial.score);
        let shown: Vec<serde_json::Value> = trials
            .into_iter()
            .take(SHOWN)
            .enumerate()
            .map(|(n, trial)| self.trial_brief(&format!("e{}", n + 1), trial, false))
            .collect();
        Ok(format!(
            "\n\nThe last edit for this cause did not help. Its mean score is {mean}, and the \
             current text has {base}. A full score is {FULL}.\nThe last edit:\n{edit}\n\nIts \
             trials:\n{trials}\n\nDoes the cause still hold? If it does, write another edit of \
             the current text for it, and not of the last edit. If it does not, make no edit.",
            mean = last.train_mean.unwrap_or_default(),
            base = self.report.base_train_mean.unwrap_or_default(),
            edit = last.text.overlay,
            trials = serde_json::to_string_pretty(&shown)?,
        ))
    }

    /// Runs the edit `n` on the train cases until its result is certain.
    async fn screen(&mut self, n: usize, base: &ArmText) -> Result<Option<Flow>> {
        let Some(candidate) = self.report.candidates.get(n).cloned() else {
            return Ok(None);
        };
        let arms = [(candidate.arm.as_str(), candidate.text.overlay.as_str())];
        if let Some(flow) = self.fill(&arms, Side::Train).await? {
            return Ok(Some(flow));
        }
        let scores = self.train_scores(&candidate.arm);
        let whole = scores.len() >= self.train_trials();
        let base_scores = self.train_scores(BASE);
        let passed =
            whole && prompt_gate::screen(&scores, &base_scores, candidate.text.chars, base.chars);
        if let Some(found) = self.report.candidates.get_mut(n) {
            found.train_mean = Some(mean(&scores).unwrap_or_default());
            found.stopped_early = !whole;
            found.passed = passed;
        }
        Ok(None)
    }

    /// The trials of one arm on the train side.
    fn train_trials(&self) -> usize {
        let rounds = usize::try_from(self.run.trials).unwrap_or(usize::MAX);
        self.report.count(Side::Train).saturating_mul(rounds)
    }

    /// Whether full credit in each trial that is left could not make the
    /// edit `arm` pass the train cases.
    pub(super) fn hopeless(&self, arm: &str) -> bool {
        let found = self.report.candidates.iter().find(|found| found.arm == arm);
        let (Some(candidate), Some(base)) = (found, self.report.base.as_ref()) else {
            return false;
        };
        let scores = self.train_scores(arm);
        let left = self.train_trials().saturating_sub(scores.len());
        !prompt_gate::can_pass(
            &scores,
            left,
            &self.train_scores(BASE),
            candidate.text.chars,
            base.chars,
        )
    }
}

#[cfg(test)]
mod tests;
