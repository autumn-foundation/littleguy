//! The reversibility of the assistant for the owner: its counters (ADR
//! `write-reversibility-in-shadow`), the undo of an earlier step while a
//! call waits, the answer about an unknown outcome, and the clear of a
//! demotion (ADR `the-owner-undoes-a-step`).
//!
//! The engine keeps the counters and the demotions in the state of the
//! assistant, across ops and continue-as-new. An undo and an answer are
//! signals to the run that waits. The daemon sends each one through the
//! runtime, never through a hook: the engine reserves their names, and
//! only the owner may send one.

use std::collections::{BTreeMap, HashSet};

use anyhow::Result;
use autumn_harvest::ExecutionId;
use autumn_harvest::jiff::Timestamp;
use autumn_harvest_agent::memory::MEMORY_TOOL;
use autumn_harvest_agent::reversibility::{
    ClearTarget, DemotionClear, ReconcileAnswer, ReconcileVerdict, Reversibility, UndoRequest,
    Waiver, WaiverSource, native_key, undo_signal,
};
use autumn_harvest_agent::{AgentState, Tool, ToolEffect, sqlite};
use autumn_harvest_sqlite::WorkflowEvent;
use littleguy_core::{Config, ReversibilityMode};
use littleguy_stores::{ApprovalRecord, SqliteStores};

use super::Daemon;
use super::gate::Waiting;
use crate::approvals::Extras;
use crate::protocol::{DemotedTool, Happened, Response, UndoStep};
use crate::undo_steps::{self, Place, Reach, Step, Unsure};

/// The mode of `config`.
pub(super) fn mode_of(config: &Config) -> ReversibilityMode {
    config
        .reversibility
        .map_or(ReversibilityMode::Off, |section| section.mode)
}

/// Whether `config` turns the gate of `enforce` on.
pub(super) fn enforces(config: &Config) -> bool {
    mode_of(config) == ReversibilityMode::Enforce
}

/// The mode of `config` and the counters of `state`, for the owner.
pub(super) fn answer(config: &Config, state: Option<&AgentState>) -> Response {
    Response::Reversibility {
        mode: String::from(mode_of(config).word()),
        counters: state.and_then(|state| state.reversibility.clone()),
        demoted: state.map(demoted_tools).unwrap_or_default(),
    }
}

/// The tools of `state` whose class the engine does not trust now.
fn demoted_tools(state: &AgentState) -> Vec<DemotedTool> {
    let native = native_key("");
    state
        .demoted
        .iter()
        .filter(|(_, demotion)| demotion.active())
        .filter_map(|(key, demotion)| {
            Some(DemotedTool {
                tool: key.strip_prefix(&native)?.to_owned(),
                violations: demotion.violations,
            })
        })
        .collect()
}

/// The tools of `tools` whose irreversible cell `config` waives, each with
/// the scope of its cell.
///
/// - Under `enforce`, each tool that only reads.
/// - Under `shadow`, also each tool that [`enforce_lifts`], and the
///   `memory` tool of the engine, which `tools` does not hold: the stores
///   of `lg` take back an edit (ADR
///   `a-memory-edit-takes-back-its-own-write`). The engine keeps the class
///   clamp in a shadow run, because such a run holds no undo token. So
///   without the waiver it counts a stop that `enforce` would not make.
/// - Under `off`, none.
pub(super) fn waived_tools(
    config: &Config,
    tools: &[std::sync::Arc<dyn Tool>],
) -> BTreeMap<String, ToolEffect> {
    let shadow = match mode_of(config) {
        ReversibilityMode::Off => return BTreeMap::new(),
        ReversibilityMode::Shadow => true,
        ReversibilityMode::Enforce => false,
    };
    tools
        .iter()
        .filter(|tool| reads(tool.as_ref()) || (shadow && enforce_lifts(tool.as_ref())))
        .map(|tool| (tool.name().to_owned(), cell_scope(tool.as_ref())))
        .chain(shadow.then(|| (MEMORY_TOOL.to_owned(), ToolEffect::Internal)))
        .collect()
}

/// The scope of the table cell of `tool`. The table has no read column, so
/// a read counts as `Internal`.
fn cell_scope(tool: &dyn Tool) -> ToolEffect {
    if reads(tool) {
        ToolEffect::Internal
    } else {
        tool.effect()
    }
}

/// Whether `tool` only reads.
fn reads(tool: &dyn Tool) -> bool {
    tool.effect() == ToolEffect::ReadOnly
}

/// Whether `enforce` runs each call of `tool` with no ask of its table,
/// because the tool takes back its own write.
///
/// The table allows an `Internal` call below irreversible and a clean
/// `Write`, such as a file write, in each kind of run. A `Write` that
/// leaves a residue, such as a mail draft, still asks when no person
/// watches, so it gets no waiver.
fn enforce_lifts(tool: &dyn Tool) -> bool {
    tool.compensates()
        && matches!(
            (tool.effect(), tool.reversibility()),
            (
                ToolEffect::Internal,
                Reversibility::Clean | Reversibility::Residue
            ) | (ToolEffect::Write, Reversibility::Clean)
        )
}

/// The waivers of the tools of [`waived_tools`], for each kind of run.
///
/// The engine cannot verify the class of a tool of `lg`, so a read counts
/// as `(internal, irreversible)`, and the table asks for that cell. A read
/// changes nothing, so the owner of the config waives the cell of each
/// one. A waiver never lowers the ask of a point of no return.
pub(super) fn waivers(waived: BTreeMap<String, ToolEffect>) -> Vec<Waiver> {
    waived
        .into_iter()
        .map(|(tool, scope)| Waiver::Native {
            tool,
            scope,
            class: Reversibility::Irreversible,
            sources: WaiverSource::KNOWN.into_iter().collect(),
            expires_at: None,
        })
        .collect()
}

/// The sent-report key of an undo back to `place`, asked while the round
/// `round` of the run `exec` waited. The engine keeps a signal outside the
/// history until it reads it, so the store remembers the ask.
fn undo_key(exec: &str, round: u32, place: Place) -> String {
    format!("undo:{exec}:{round}:{place}")
}

/// The next run and the checkpoint it starts from.
fn continuation(events: &[WorkflowEvent]) -> Option<(ExecutionId, AgentState)> {
    let last @ WorkflowEvent::WorkflowContinuedAsNew { new_exec_id, .. } = events.last()? else {
        return None;
    };
    Some((*new_exec_id, super::one_shot::state_in(last)?))
}

/// The sent-report key of an answer on the signal `signal` of `exec`.
fn answer_key(exec: &str, signal: &str) -> String {
    format!("reconcile:{exec}:{signal}")
}

/// What an undo reaches while the run `exec` waits on `signal`, less each
/// step whose undo is on its way. It names the oldest such step.
fn reach(
    stores: &SqliteStores,
    events: &[WorkflowEvent],
    exec: &str,
    signal: &str,
) -> Result<Reach> {
    let now_ms = Timestamp::now().as_millisecond();
    let all = undo_steps::reach_of(events, signal, &HashSet::new(), now_ms);
    let Some((wait, _)) = undo_steps::wait_place(signal) else {
        return Ok(all);
    };
    let mut asked = HashSet::new();
    for step in &all.steps {
        if stores.was_sent(&undo_key(exec, wait.round, step.place))? {
            asked.insert(step.place);
        }
    }
    if asked.is_empty() {
        return Ok(all);
    }
    let mut left = undo_steps::reach_of(events, signal, &asked, now_ms);
    // The steps are newest first.
    left.asked = all
        .steps
        .into_iter()
        .rfind(|step| asked.contains(&step.place));
    Ok(left)
}

/// The unknown outcome that holds `record`, unless its answer is on its
/// way.
fn unsure(stores: &SqliteStores, record: &ApprovalRecord, exec: &str) -> Result<Option<Unsure>> {
    let Some(unsure) = undo_steps::unsure_in(&record.reason) else {
        return Ok(None);
    };
    let answered = stores.was_sent(&answer_key(exec, &unsure.signal))?;
    Ok((!answered).then_some(unsure))
}

/// What the owner can do on `record` beside the decision. `history` reads
/// the history of a run. Only `enforce` offers anything. A read that fails
/// offers nothing, so it never stops a notice or a listing.
pub(super) fn extras(
    config: &Config,
    stores: &SqliteStores,
    record: &ApprovalRecord,
    history: impl FnOnce(ExecutionId) -> Result<Vec<WorkflowEvent>>,
) -> Extras {
    if !enforces(config) {
        return Extras::default();
    }
    let (Some(signal), Some(exec)) = (&record.signal, &record.execution) else {
        return Extras::default();
    };
    let found = exec
        .parse::<ExecutionId>()
        .map_err(anyhow::Error::from)
        .and_then(history)
        .and_then(|events| {
            let reach = reach(stores, &events, exec, signal)?;
            Ok((reach, unsure(stores, record, exec)?))
        });
    match found {
        Ok((reach, unsure)) => Extras {
            approval_ends_undo: reach.approval_ends
                && (reach.asked.is_some() || !reach.steps.is_empty()),
            undo_asked: reach.asked.as_ref().map(entry),
            undo: reach.steps.iter().map(entry).collect(),
            happened: match unsure {
                None => Vec::new(),
                Some(Unsure {
                    clear_only: true, ..
                }) => vec![Happened::Clear],
                Some(_) => vec![Happened::Ran, Happened::NotRun],
            },
        },
        Err(error) => {
            tracing::warn!(error = %format!("{error:#}"), approval = record.id, "the steps of a request did not read");
            Extras::default()
        }
    }
}

/// The entry of `step` for the owner.
fn entry(step: &Step) -> UndoStep {
    UndoStep {
        call: step.place.to_string(),
        tool: step.tool.clone(),
        text: step.text.clone(),
    }
}

/// The verdict that the engine takes for `happened`.
const fn verdict(happened: Happened) -> ReconcileVerdict {
    match happened {
        Happened::Ran => ReconcileVerdict::Landed,
        Happened::NotRun => ReconcileVerdict::NotLanded,
        Happened::Clear => ReconcileVerdict::ClearAll,
    }
}

impl Daemon {
    /// Asks the run that waits to undo the step `call`, a place or a call
    /// id, and each step after it, for the owner `by`. `id` names the
    /// request that waits, and `None` takes the newest one. Returns the
    /// text for the person, or why nothing was sent.
    ///
    /// The engine reads the signal before the next turn of the model, so
    /// the request still needs its decision, and the run does not move
    /// here.
    ///
    /// # Errors
    ///
    /// Returns an error when the store or the runtime fails.
    pub(super) fn undo(
        &mut self,
        id: Option<i64>,
        call: &str,
        by: &str,
    ) -> Result<Result<String, String>> {
        if !enforces(&self.kit.config) {
            return Ok(Err(String::from(
                "undo is off: set [reversibility] mode = \"enforce\" and restart",
            )));
        }
        let Some(id) = id.map_or_else(|| self.newest_wait(), |id| Ok(Some(id)))? else {
            return Ok(Err(String::from(
                "no call waits, so there is no step to undo",
            )));
        };
        let Waiting {
            stores,
            record,
            signal,
            exec,
        } = match self.waiting_request(id)? {
            Ok(waiting) => waiting,
            Err(text) => return Ok(Err(text)),
        };
        let events = self.rt.load_history(exec)?;
        let run = exec.to_string();
        let reach = reach(&stores, &events, &run, &signal)?;
        let place = Place::parse(call);
        let Some(step) = reach
            .steps
            .iter()
            .find(|step| Some(step.place) == place || step.call_id == call)
        else {
            return Ok(Err(format!(
                "request #{id} has no step `{call}` to undo: it does not exist, its undo is on \
                 its way, or nobody can take it back now. `lg approvals` lists the steps"
            )));
        };
        let Some((wait, _)) = undo_steps::wait_place(&signal) else {
            return Ok(Err(format!("request #{id} takes no undo")));
        };
        self.rt.send_signal(
            exec,
            &undo_signal(step.place.round, step.place.position, &step.call_id),
            serde_json::to_value(UndoRequest::new().requested_by(by))?,
        )?;
        stores.mark_sent(&undo_key(&run, wait.round, step.place))?;
        tracing::info!(approval = record.id, step = %step.place, tool = %step.tool, "the owner asked for an undo");
        let next = if reach.approval_ends {
            format!(
                "Now deny request #{id}: nobody can take `{}` back, so an approval of it makes \
                 the undo come too late.",
                record.tool
            )
        } else {
            format!("Now approve or deny request #{id}.")
        };
        Ok(Ok(format!(
            "The undo back to {} `{}` runs before my next turn. {next}",
            step.place, step.tool
        )))
    }

    /// The newest request that waits for a decision.
    fn newest_wait(&self) -> Result<Option<i64>> {
        let Some(stores) = &self.approvals else {
            return Ok(None);
        };
        Ok(stores
            .open_approvals()?
            .into_iter()
            .filter(|record| record.verdict.is_none() && record.signal.is_some())
            .map(|record| record.id)
            .max())
    }

    /// Tells the run that waits on request `id` what happened to the
    /// earlier call that holds it. Returns the text for the person, or why
    /// nothing was sent. The request still needs its decision.
    ///
    /// # Errors
    ///
    /// Returns an error when the store or the runtime fails.
    pub(super) fn reconcile(
        &mut self,
        id: i64,
        happened: Happened,
        by: &str,
    ) -> Result<Result<String, String>> {
        let Waiting {
            stores,
            record,
            exec,
            ..
        } = match self.waiting_request(id)? {
            Ok(waiting) => waiting,
            Err(text) => return Ok(Err(text)),
        };
        let run = exec.to_string();
        let Some(unsure) = unsure(&stores, &record, &run)? else {
            return Ok(Err(format!(
                "request #{id} waits on no unknown outcome, or its answer is on its way"
            )));
        };
        if unsure.clear_only && happened != Happened::Clear {
            return Ok(Err(format!(
                "too many calls of `{}` have an unknown outcome: run `lg reconcile {id} clear`",
                record.tool
            )));
        }
        let answer = ReconcileAnswer::new(verdict(happened)).answered_by(by);
        self.rt
            .send_signal(exec, &unsure.signal, serde_json::to_value(answer)?)?;
        stores.mark_sent(&format!("answered:{run}"))?;
        stores.mark_sent(&answer_key(&run, &unsure.signal))?;
        tracing::info!(
            approval = id,
            ?happened,
            "the owner answered an unknown outcome"
        );
        Ok(Ok(format!("Noted. Now approve or deny request #{id}.")))
    }

    /// Harvest 0.12 drains answers at op start and before a call of the
    /// same tool. An answer after the last such check stays in the history
    /// of the old run. Give it to the next op if the checkpoint still holds
    /// its entry (#710). A run can have several waits, so check all its
    /// answers when the final wait closes.
    pub(super) fn carry_answers(
        &mut self,
        stores: &SqliteStores,
        previous: &str,
        current: &str,
    ) -> Result<()> {
        if !stores.was_sent(&format!("answered:{previous}"))? {
            return Ok(());
        }
        let events = self.rt.load_history(previous.parse()?)?;
        let Some((mut next, state)) = continuation(&events) else {
            return Ok(());
        };
        let mut entries = Vec::new();
        for (tool, pending) in &state.unresolved {
            for entry in pending.entries.iter().chain(&pending.overflow_signal) {
                entries.push((tool, entry));
            }
        }
        // Startup can queue a timer change behind a held call (#837).
        // Follow the checkpoints it and other queued ops leave. Never
        // revive an answer once its entry disappears.
        while next.to_string() != current && !entries.is_empty() {
            let history = self.rt.load_history(next)?;
            let Some((successor, checkpoint)) = continuation(&history) else {
                return Ok(());
            };
            entries.retain(|(tool, entry)| {
                checkpoint.unresolved.get(*tool).is_some_and(|pending| {
                    pending.entries.contains(entry)
                        || pending.overflow_signal.as_ref() == Some(*entry)
                })
            });
            next = successor;
        }
        for (_, entry) in entries {
            let key = answer_key(previous, &entry.signal);
            if stores.was_sent(&key)?
                && let Some(payload) = events.iter().find_map(|event| match event {
                    WorkflowEvent::SignalReceived {
                        signal_name,
                        payload,
                    } if *signal_name == entry.signal => Some(payload),
                    _ => None,
                })
            {
                self.rt
                    .send_signal_idempotent(next, &entry.signal, payload.clone(), Some(&key))?;
            }
        }
        Ok(())
    }

    /// `lg reversibility clear`: trusts the class of `tool` again. The
    /// clear names the count of violations that the owner saw, so a later
    /// violation keeps the tool demoted.
    ///
    /// # Errors
    ///
    /// Returns an error when the runtime fails.
    pub(super) async fn clear_demotion(&mut self, tool: &str) -> Result<Response> {
        let id = self.routing.assistant().clone();
        let state = sqlite::state(&self.rt, &id).await?;
        let Some(demoted) = state
            .as_ref()
            .map(demoted_tools)
            .unwrap_or_default()
            .into_iter()
            .find(|demoted| demoted.tool == tool)
        else {
            return Ok(Response::Error {
                message: format!(
                    "the engine trusts the class of `{tool}`, so there is nothing to clear"
                ),
            });
        };
        let clear = DemotionClear::new(ClearTarget::Native {
            tool: demoted.tool,
            violations: demoted.violations,
        })
        .cleared_by(self.kit.config.owner.as_str());
        sqlite::clear_demotion(&mut self.rt, &id, &clear)?;
        tracing::info!(
            tool,
            violations = demoted.violations,
            "the owner cleared a demotion"
        );
        Ok(Response::Noted {
            text: format!(
                "The next op trusts the class of `{tool}` again. It broke its class {} times.",
                demoted.violations
            ),
        })
    }
}
