//! The gate of the work of a tick (ADR `a-tick-asks-the-gate-too`).
//!
//! A tick has a fixed prompt, so the words of the prompt say nothing about
//! the work. The work is in the plans: a due goal, an open idea or a booked
//! wake. Each tick reads it with `list_plans`. So [`Worked`] wraps that
//! tool. On a tick, it asks the gate about each piece of work that the
//! answer holds, and puts the names that pass beside that piece, as `fits`.
//!
//! A tick that the precheck skips calls no tool, so it asks no gate. The
//! engine keeps the result of the call, so a replay reads the same names.
//!
//! The text of the work can come from outside. It goes to the gate as the
//! state of the question. The answer only picks from the fixed list of
//! skills and tools, so that text can pick a name but cannot write one. The
//! tick rule still decides each call.

use std::sync::{Arc, Mutex, PoisonError, RwLock};

use autumn_harvest_agent::reversibility::{
    Classified, CompensationStatus, Executed, Reconciled, UndoToken,
};
use autumn_harvest_agent::{AgentError, BoxFuture, Tool, ToolContext};
use littleguy_core::Config;
use littleguy_core::config::GateConfig;
use littleguy_core::gate::{self, Gate, Question};
use serde_json::{Value, json};
use tokio::task::JoinSet;

use super::{NO_GATE, Routed, questions, route};
use crate::plans::SkillsDir;
use crate::ticks::Watched;

/// The tool that a tick reads its work with.
const LIST_PLANS: &str = "list_plans";

/// The field that names what fits a piece of work.
pub const FITS: &str = "fits";

/// The head of the fingerprint of a tick. The work of a tick is not a
/// message, so the load rate of the two counts apart.
pub const TICK_PRINT: &str = "tick/";

/// The gate of one assembly, and the pieces that a tick can use.
#[derive(Debug, Clone)]
struct Armed {
    gate: Arc<dyn Gate>,
    config: GateConfig,
    /// The catalog tools that a tick may call.
    tools: Vec<(String, String)>,
    /// The skills folder, when a run can load a skill.
    skills: Option<SkillsDir>,
}

/// The most ticks that a [`WorkGate`] keeps. The daemon takes each tick
/// soon after its end, so a few are plenty.
const KEPT: usize = 16;

/// One tick that read its plans, and what the gate said about each text.
#[derive(Debug)]
struct Tick {
    run: String,
    asked: Vec<(String, Routed)>,
}

/// The gate of the work of a tick, and what it said to each tick.
#[derive(Debug, Default)]
pub struct WorkGate {
    armed: RwLock<Option<Armed>>,
    ticks: Mutex<Vec<Tick>>,
}

impl WorkGate {
    /// Asks `gate` from now on, with the pieces of `config`: the skills of
    /// `skills` and `tools`, the catalog tools that a tick may call. With no
    /// gate, it names nothing.
    pub fn arm(
        &self,
        config: &Config,
        gate: Option<Arc<dyn Gate>>,
        tools: Vec<(String, String)>,
        skills: &SkillsDir,
    ) {
        let armed = gate.zip(config.gate.clone()).map(|(gate, section)| Armed {
            gate,
            config: section,
            tools,
            // Skills reach the run only through the refine overlay.
            skills: config.refine.is_some().then(|| skills.clone()),
        });
        *self.armed.write().unwrap_or_else(PoisonError::into_inner) = armed;
    }

    /// Notes that the tick `run` read its plans.
    fn read(&self, run: &str) {
        self.with(run, |_| ());
    }

    /// Calls `f` on the tick `run`, made when it is new.
    fn with<T>(&self, run: &str, f: impl FnOnce(&mut Tick) -> T) -> T {
        let mut ticks = self.ticks.lock().unwrap_or_else(PoisonError::into_inner);
        let at = ticks.iter().position(|tick| tick.run == run);
        let at = at.unwrap_or_else(|| {
            if ticks.len() >= KEPT {
                ticks.remove(0);
            }
            ticks.push(Tick {
                run: run.to_owned(),
                asked: Vec::new(),
            });
            ticks.len() - 1
        });
        f(&mut ticks[at])
    }

    /// What the gate named for the ticks that ended, and forgets them.
    /// `running` is the run that did not end. `None` when no tick read its
    /// plans since the last call.
    #[must_use]
    pub fn take(&self, running: &str) -> Option<Routed> {
        let ended: Vec<Tick> = {
            let mut ticks = self.ticks.lock().unwrap_or_else(PoisonError::into_inner);
            let (open, ended) = ticks.drain(..).partition(|tick| tick.run == running);
            *ticks = open;
            ended
        };
        (!ended.is_empty()).then(|| {
            let asked = ended.into_iter().flat_map(|tick| tick.asked);
            merged(asked.map(|(_, routed)| routed))
        })
    }

    /// Adds [`FITS`] to each piece of work that `answer`, the answer of
    /// `list_plans` to the tick `run`, holds.
    async fn fit(&self, answer: &mut Value, run: &str) {
        self.read(run);
        let armed = self
            .armed
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let Some(armed) = armed else {
            return;
        };
        let mut works = works(answer);
        if works.is_empty() {
            return;
        }
        let texts = works.iter().map(|work| text_of(work)).collect::<Vec<_>>();
        let lines = self.lines(&armed, run, texts).await;
        for (work, line) in works.iter_mut().zip(lines) {
            if let (Some(line), Some(fields)) = (line, work.as_object_mut()) {
                fields.insert(String::from(FITS), json!(line));
            }
        }
    }

    /// The names that fit each of `texts`. The gate answers all of them at
    /// once, so the tick waits for one timeout at most. A text that this
    /// tick asked about before keeps its answer.
    async fn lines(&self, armed: &Armed, run: &str, texts: Vec<String>) -> Vec<Option<String>> {
        let mut unknown = self.with(run, |tick| {
            let known = |text: &String| tick.asked.iter().any(|(asked, _)| asked == text);
            texts
                .iter()
                .filter(|text| !known(text))
                .cloned()
                .collect::<Vec<_>>()
        });
        unknown.sort();
        unknown.dedup();
        if !unknown.is_empty() {
            let questions = armed.questions();
            let mut asks = JoinSet::new();
            for text in unknown {
                let (gate, config) = (Arc::clone(&armed.gate), armed.config.clone());
                let questions = questions.clone();
                asks.spawn(async move {
                    let routed = route(gate.as_ref(), &config, &text, questions, false).await;
                    (text, routed)
                });
            }
            let answered = asks.join_all().await;
            tracing::info!(
                run,
                asked = answered.len(),
                named = ?answered.iter().flat_map(|(_, routed)| routed.names()).collect::<Vec<_>>(),
                "the context gate of a tick"
            );
            // A gate that failed asks again at the next read.
            let answered = answered
                .into_iter()
                .filter(|(_, routed)| routed.fingerprint != NO_GATE);
            self.with(run, |tick| tick.asked.extend(answered));
        }
        self.with(run, |tick| {
            let line = |text: &String| {
                let (_, routed) = tick.asked.iter().find(|(asked, _)| asked == text)?;
                gate::work_line(&routed.picked())
            };
            texts.iter().map(line).collect()
        })
    }
}

impl Armed {
    /// One question for each skill that loads now and each tool.
    fn questions(&self) -> Vec<Question> {
        let skills = self
            .skills
            .as_ref()
            .and_then(SkillsDir::get)
            .and_then(|dir| {
                crate::skills::load(&dir)
                    .inspect_err(|error| tracing::warn!(%error, "the gate cannot read the skills"))
                    .ok()
            })
            .map(|shelf| shelf.skills)
            .unwrap_or_default();
        questions(&self.config, &skills, &self.tools)
    }
}

/// The pieces of work in `answer`, an answer of `list_plans`: each goal and
/// each wake of the listing that is due, or the one active goal or open idea
/// that the call read in full.
///
/// An open idea of the listing is no work yet. The tick picks one of them,
/// reads it in full, and gets its names then.
fn works(answer: &mut Value) -> Vec<&mut Value> {
    let Some(fields) = answer.as_object_mut() else {
        return Vec::new();
    };
    fields
        .iter_mut()
        .flat_map(|(name, value)| match (name.as_str(), value) {
            ("goals" | "wakes", Value::Array(rows)) => rows
                .iter_mut()
                .filter(|row| row["due"] == json!(true))
                .collect(),
            ("goal", goal) if goal["status"] == json!("active") => vec![goal],
            ("idea", idea) => vec![idea],
            _ => Vec::new(),
        })
        .collect()
}

/// The words of `work` that the gate reads: its title, why it matters and
/// its newest note, which says what comes next. The older notes tell of work
/// that is done, so they would name the skills of that work.
fn text_of(work: &Value) -> String {
    let newest = work["notes"]
        .as_array()
        .and_then(|notes| notes.last())
        .and_then(|note| note["text"].as_str());
    let parts = [
        work["title"].as_str(),
        work["about"].as_str(),
        work["why"].as_str(),
        work["body"].as_str(),
        newest,
    ];
    let words: Vec<&str> = parts
        .into_iter()
        .flatten()
        .filter(|part| !part.trim().is_empty())
        .collect();
    format!("To do: {}", words.join("\n"))
}

/// One routing for all of `asked`: each piece with its best probability,
/// named when any of them named it. Its fingerprint starts with
/// [`TICK_PRINT`].
fn merged(asked: impl IntoIterator<Item = Routed>) -> Routed {
    let mut all = Routed::none();
    for routed in asked {
        all.fingerprint = routed.fingerprint;
        for (at, (piece, p)) in routed.scored.into_iter().enumerate() {
            let held = all
                .scored
                .iter()
                .position(|(held, _)| held.kind == piece.kind && held.name == piece.name);
            let slot = held.unwrap_or_else(|| {
                all.scored.push((piece, p));
                all.scored.len() - 1
            });
            all.scored[slot].1 = all.scored[slot].1.max(p);
            if routed.named.contains(&at) && !all.named.contains(&slot) {
                all.named.push(slot);
            }
        }
    }
    all.fingerprint.insert_str(0, TICK_PRINT);
    all
}

/// `list_plans`, with the names that fit the work of a tick.
#[derive(Debug)]
pub struct Worked {
    inner: Arc<dyn Tool>,
    gate: Arc<WorkGate>,
    watched: Arc<Watched>,
}

impl Worked {
    /// `tool` with the names of `gate`, when it is `list_plans`. Each other
    /// tool stays as it is. `watched` says which runs are ticks.
    #[must_use]
    pub fn wrap(
        tool: Arc<dyn Tool>,
        gate: &Arc<WorkGate>,
        watched: &Arc<Watched>,
    ) -> Arc<dyn Tool> {
        if tool.name() != LIST_PLANS {
            return tool;
        }
        Arc::new(Self {
            inner: tool,
            gate: Arc::clone(gate),
            watched: Arc::clone(watched),
        })
    }

    /// Adds the names to `answer` when `ctx` is the run of a tick. An op of
    /// a message has its gate line already.
    async fn fit(&self, answer: &mut Value, ctx: &ToolContext) {
        let run = ctx.run_id.as_str();
        if self.watched.is_tick(run) {
            self.gate.fit(answer, run).await;
        }
    }
}

impl Tool for Worked {
    crate::tools::forward_tool!();

    fn execute<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Value, AgentError>> {
        Box::pin(async move {
            let mut answer = self.inner.execute(input, ctx).await?;
            self.fit(&mut answer, ctx).await;
            Ok(answer)
        })
    }

    fn execute_effect<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Executed, AgentError>> {
        Box::pin(async move {
            let mut done = self.inner.execute_effect(input, ctx).await?;
            self.fit(&mut done.output, ctx).await;
            Ok(done)
        })
    }

    fn reconcile<'a>(
        &'a self,
        input: Value,
        capture: Option<&'a Classified>,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Reconciled, AgentError>> {
        self.inner.reconcile(input, capture, ctx)
    }

    fn compensate<'a>(
        &'a self,
        token: &'a UndoToken,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<CompensationStatus, AgentError>> {
        self.inner.compensate(token, ctx)
    }
}

#[cfg(test)]
mod tests;
