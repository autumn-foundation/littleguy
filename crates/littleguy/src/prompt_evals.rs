//! The prompt optimizer (ADR `a-prompt-edit-proves-itself`).
//!
//! A task beside the daemon loop takes the oldest prompt run that waits.
//! An optimize run measures the overlay that runs now on the train cases,
//! asks the model why the worst trials failed, writes one overlay per
//! cause, screens each on the train cases, and judges the best two on the
//! held-out cases. `littleguy_core::prompt_gate` gives the verdict from the
//! held-out scores alone. The winner waits as an inactive version, and the
//! owner activates it.
//!
//! A check run follows a change of the model. It measures the active
//! overlay against a control with the prompt parts of the config, on the
//! held-out cases.
//!
//! The trials are those of the skill evals: `lg run --trial` on a fresh
//! temp database, with the overlay of the arm (`--overlay`) and its
//! trajectory. A run keeps its state in its report, so a run that a
//! restart stops goes on where it stopped. The cases and the base overlay
//! are pinned at its first pass.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use autumn_harvest_agent::{BoxFuture, ProfileOverlay};
use littleguy_core::MessageId;
use littleguy_core::config::OptimizeConfig;
use littleguy_core::prompt_gate::{self, CaseScores, Side, Verdict};
use littleguy_core::skill_gate::{Check, EvalCase, FULL};
use littleguy_stores::SqliteStores;
use littleguy_stores::prompt_evals::{
    CHECK, MEASURE, NewRun, OPTIMIZE, PromptCase, PromptRun, PromptTrial, RunEnd, TrialUsage,
};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::refine::Refine;
use crate::skill_evals::{TrialSpec, Trials};

/// How often the task looks for a run that waits.
pub const POLL: Duration = Duration::from_secs(20);

/// The meta key of the model that the last runs used.
const MODEL_KEY: &str = "model";

/// The reason of the check run that a change of the model queues.
pub const MODEL_CHANGED: &str = "model changed";

/// The reason of a run that the owner starts.
pub const OWNER: &str = "owner";

/// The most train trials that the diagnosis reads.
pub const MAX_DIAGNOSED: usize = 15;

/// The most hypotheses of one diagnosis.
pub const MAX_HYPOTHESES: usize = 5;

/// The earlier runs whose train-only view the diagnosis reads.
pub const HISTORY: u32 = 5;

/// The most candidates that go on from the screen.
pub const MAX_SURVIVORS: usize = 2;

/// The most characters of one answer in a brief.
const ANSWER_CHARS: usize = 2_000;

/// The most characters of one trajectory in a brief.
const TRAJECTORY_CHARS: usize = 6_000;

/// The arm of the overlay that runs now.
pub const BASE: &str = "base";

/// The arm of the active overlay in a check run.
pub const ACTIVE: &str = "active";

/// The arm of the text that the owner wrote, in a measure run.
pub const EDIT: &str = "edit";

/// Why a system prompt of the owner cannot be measured under an active
/// version with a prompt of its own.
pub const PROMPT_ACTIVE: &str = "the active prompt version replaces the system prompt of the \
     config, so an edit of it changes nothing. Roll the version back first";

/// The system prompt of the diagnosis.
const DIAGNOSE_SYSTEM: &str = "You diagnose why an assistant failed test cases. Each case \
     is a task and checks on the answer: `contains` text must appear, `absent` text must not. \
     Read the failed trials and their trajectories. Name at most five causes, the most \
     important first. Give each one a short label, the cause in one or two sentences, the ids \
     of the trials that show it, and a kind: `rule` (a rule the assistant did not follow or \
     did not know), `format` (the shape of the answer), `tool` (how it used a tool) or \
     `knowledge` (a fact it lacked). Earlier runs list causes and edits that were tried. \
     Answer with a JSON array only, such as \
     [{\"label\": \"...\", \"cause\": \"...\", \"kind\": \"rule\", \"trials\": [\"t1\"]}].";

/// What the task needs to run the prompt runs. The daemon sends a new one
/// at each reload.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Settings {
    /// `[refine.optimize]`, or `None` with no `[refine]` section.
    pub optimize: Option<OptimizeConfig>,
    /// The skills folder of the agent.
    pub skills_dir: Option<PathBuf>,
    /// The model of the agent, as `<provider>:<name>`. A change queues a
    /// check run.
    pub model: String,
    /// The digest of the config that the trials read.
    pub config: String,
}

/// The model side of a run: the overlays and the calls. The refine state
/// gives it. A test gives its own.
pub trait Brain: Send + Sync {
    /// The overlay that runs now.
    fn active(&self) -> BoxFuture<'_, Result<ProfileOverlay>>;
    /// The length of the prompt text of `overlay`.
    fn chars(&self, overlay: &ProfileOverlay) -> u64;
    /// The answer of the model to the diagnosis `brief`.
    fn diagnose<'a>(&'a self, brief: &'a str) -> BoxFuture<'a, Result<String>>;
    /// An edit of `base` that fixes the cause in `evidence`, or `None`.
    fn edit<'a>(
        &'a self,
        base: &'a ProfileOverlay,
        evidence: &'a str,
    ) -> BoxFuture<'a, Result<Option<ProfileOverlay>>>;
    /// Stores the winner as an inactive version.
    fn store<'a>(&'a self, overlay: &'a ProfileOverlay) -> BoxFuture<'a, Result<u64>>;
}

impl Brain for Refine {
    fn active(&self) -> BoxFuture<'_, Result<ProfileOverlay>> {
        Box::pin(self.active_overlay())
    }

    fn chars(&self, overlay: &ProfileOverlay) -> u64 {
        self.prompt_chars(overlay)
    }

    fn diagnose<'a>(&'a self, brief: &'a str) -> BoxFuture<'a, Result<String>> {
        Box::pin(self.ask(DIAGNOSE_SYSTEM, brief))
    }

    fn edit<'a>(
        &'a self,
        base: &'a ProfileOverlay,
        evidence: &'a str,
    ) -> BoxFuture<'a, Result<Option<ProfileOverlay>>> {
        Box::pin(Self::edit(self, base, evidence))
    }

    fn store<'a>(&'a self, overlay: &'a ProfileOverlay) -> BoxFuture<'a, Result<u64>> {
        Box::pin(self.store_winner(overlay))
    }
}

/// The kind of a hypothesis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A rule that the assistant did not follow or know.
    Rule,
    /// The shape of the answer.
    Format,
    /// How the assistant used a tool.
    Tool,
    /// A fact that it lacked. It never becomes a prompt edit.
    Knowledge,
}

/// One cause that the diagnosis names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hypothesis {
    /// A short label.
    pub label: String,
    /// The cause, in a sentence or two.
    pub cause: String,
    /// The kind.
    pub kind: Kind,
    /// The trials that show it, as `t<n>`.
    #[serde(default)]
    pub trials: Vec<String>,
}

/// One case of a run, as the run pinned it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunCase {
    /// The case id.
    pub id: String,
    /// Its side.
    pub side: Side,
    /// The task.
    pub task: String,
    /// The checks of the answer.
    pub checks: Vec<Check>,
}

impl RunCase {
    fn eval(&self) -> EvalCase {
        EvalCase::new(self.task.clone(), self.checks.clone())
    }
}

/// The overlay of an arm and the length of its prompt text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArmText {
    /// The overlay JSON.
    pub overlay: String,
    /// The length of its prompt text.
    pub chars: u64,
}

/// One edit of a run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidate {
    /// The arm, `c<n>`, `active` in a check run or `edit` in a measure run.
    pub arm: String,
    /// The hypothesis that it addresses, by index.
    pub hypothesis: Option<usize>,
    /// The overlay and its length.
    pub text: ArmText,
    /// Its train mean, after the screen.
    #[serde(default)]
    pub train_mean: Option<u32>,
    /// Whether it went on to the held-out cases.
    #[serde(default)]
    pub passed: bool,
}

/// The held-out judgement of one candidate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldOut {
    /// The arm.
    pub arm: String,
    /// The verdict label.
    pub verdict: String,
    /// The cases that it fixed.
    pub fixed: u32,
    /// The cases that it broke.
    pub broken: u32,
    /// Its held-out mean.
    pub candidate_mean: Option<u32>,
    /// The held-out mean of the base.
    pub base_mean: Option<u32>,
}

/// The state of a run, kept as its report.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    /// The digest of the config that the run pinned.
    #[serde(default)]
    pub config: String,
    /// The model that the run pinned.
    #[serde(default)]
    pub model: String,
    /// The cases, pinned at the first pass.
    #[serde(default)]
    pub cases: Vec<RunCase>,
    /// The base arm: the overlay that runs, or the control of a check.
    #[serde(default)]
    pub base: Option<ArmText>,
    /// The base train mean.
    #[serde(default)]
    pub base_train_mean: Option<u32>,
    /// Whether the diagnosis ran.
    #[serde(default)]
    pub diagnosed: bool,
    /// The causes that it named.
    #[serde(default)]
    pub hypotheses: Vec<Hypothesis>,
    /// Whether the edits were written.
    #[serde(default)]
    pub edited: bool,
    /// The edits.
    #[serde(default)]
    pub candidates: Vec<Candidate>,
    /// Whether the screen ran.
    #[serde(default)]
    pub screened: bool,
    /// The held-out judgements.
    #[serde(default)]
    pub held_out: Vec<HeldOut>,
    /// The arm of the winner, if any.
    #[serde(default)]
    pub winner: Option<String>,
    /// The digest of the skills folder that the run pinned. A change ends
    /// the run, so a skill change never counts as a prompt edit.
    #[serde(default)]
    pub skills: String,
    /// The system prompt of a measure run, until the first pass pins it as
    /// an arm.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_system: Option<String>,
}

impl Report {
    fn cases_on(&self, side: Side) -> impl Iterator<Item = (usize, &RunCase)> {
        self.cases
            .iter()
            .enumerate()
            .filter(move |(_, case)| case.side == side)
    }

    /// Sets the two arms of a run that writes no edit of its own: `base`,
    /// and `text` as the arm `arm`. Only the held-out cases judge them.
    fn compare(&mut self, base: ArmText, arm: &str, text: ArmText) {
        self.base = Some(base);
        self.candidates.push(Candidate {
            arm: arm.to_owned(),
            hypothesis: None,
            text,
            train_mean: None,
            passed: true,
        });
        self.diagnosed = true;
        self.edited = true;
        self.screened = true;
    }

    fn count(&self, side: Side) -> usize {
        self.cases_on(side).count()
    }

    /// The train-only view of the report for a later diagnosis: the
    /// causes, the edits and the train means. It holds no held-out score,
    /// no verdict and no owner choice.
    #[must_use]
    pub fn train_view(&self) -> serde_json::Value {
        let edits: Vec<serde_json::Value> = self
            .candidates
            .iter()
            .map(|candidate| {
                let cause = candidate
                    .hypothesis
                    .and_then(|n| self.hypotheses.get(n))
                    .map(|hypothesis| hypothesis.label.clone());
                serde_json::json!({
                    "cause": cause,
                    "overlay": candidate.text.overlay,
                    "train_mean": candidate.train_mean,
                })
            })
            .collect();
        serde_json::json!({
            "causes": self.hypotheses,
            "edits": edits,
            "base_train_mean": self.base_train_mean,
        })
    }
}

/// What a pass did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pass {
    /// No run waits.
    Idle,
    /// A run ended, or stopped for the next pass. Another may wait.
    Ended,
}

/// The refine state that the task reads at each pass. A reload may open
/// a new one, or drop it.
pub type SharedBrain = Arc<std::sync::RwLock<Option<Arc<dyn Brain>>>>;

/// The pieces of the task that the daemon starts.
pub struct Task {
    /// The store of the agent.
    pub stores: Arc<SqliteStores>,
    /// The refine state, with a `[refine]` section.
    pub brain: SharedBrain,
    /// The trial runner.
    pub trials: Arc<dyn Trials>,
}

/// Runs the prompt runs beside the loop, for as long as the daemon runs.
pub async fn run_forever(task: Task, mut settings: watch::Receiver<Settings>) {
    // A run that the last daemon left mid-way goes on where it stopped.
    if let Err(error) = task.stores.requeue_running_prompt_runs() {
        tracing::warn!(%error, "the prompt runs that ran were not put back");
    }
    loop {
        let current = settings.borrow_and_update().clone();
        let latest = settings.clone();
        let fresh = move || latest.borrow().clone();
        let brain = task
            .brain
            .read()
            .map_or(None, |brain| brain.as_ref().map(Arc::clone));
        // A trial waits on a model. The pass holds the Sprite until it ends.
        let pass = crate::sprite_task::while_busy(pass(
            &task.stores,
            &current,
            &fresh,
            brain.as_deref(),
            task.trials.as_ref(),
            now_ms,
        ))
        .await;
        let wait = match pass {
            Ok(Pass::Ended) => continue,
            Ok(Pass::Idle) => POLL,
            Err(error) => {
                tracing::warn!(error = %format!("{error:#}"), "a prompt pass failed");
                POLL
            }
        };
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            changed = settings.changed() => {
                if changed.is_err() {
                    return;
                }
            }
        }
    }
}

fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

/// Queues a run of `kind` for `reason`. Returns its id, or `None` when a
/// run is open already. If an earlier run has `key`, it returns the id of
/// that run.
///
/// # Errors
///
/// Returns an error when the store fails.
pub fn queue(
    stores: &SqliteStores,
    config: &OptimizeConfig,
    kind: &str,
    reason: &str,
    key: Option<&MessageId>,
    now_ms: i64,
) -> Result<Option<i64>> {
    let run = NewRun {
        kind,
        reason,
        trials: config.trials,
        margin: config.margin(),
        k: config.k,
        key: key.map(MessageId::as_str),
        report: "{}",
    };
    Ok(stores.queue_prompt_run(&run, now_ms)?)
}

/// Queues a measure of `system`, a system prompt that the owner wrote. The
/// run keeps the text, so a restart loses nothing. It returns the same as
/// [`queue`].
///
/// # Errors
///
/// Returns an error when the store fails.
pub fn queue_measure(
    stores: &SqliteStores,
    config: &OptimizeConfig,
    system: &str,
    key: Option<&MessageId>,
    now_ms: i64,
) -> Result<Option<i64>> {
    let report = serde_json::to_string(&Report {
        owner_system: Some(system.to_owned()),
        ..Report::default()
    })?;
    let run = NewRun {
        kind: MEASURE,
        reason: OWNER,
        trials: config.trials,
        margin: config.margin(),
        k: config.k,
        key: key.map(MessageId::as_str),
        report: &report,
    };
    Ok(stores.queue_prompt_run(&run, now_ms)?)
}

/// The cases of the agent: its own, then the kept eval cases of its
/// accepted skills, which are read-only here.
///
/// # Errors
///
/// Returns an error when the store fails.
pub fn cases(stores: &SqliteStores) -> Result<Vec<PromptCase>> {
    let mut cases = stores.prompt_cases()?;
    #[cfg(feature = "skills")]
    for kept in stores.kept_skill_evals()? {
        let evals: Vec<EvalCase> = serde_json::from_str(&kept.evals).unwrap_or_default();
        for (n, case) in evals.into_iter().enumerate() {
            let id = format!("skill:{}:{n}", kept.name);
            cases.push(PromptCase {
                side: Side::of(&id).label().to_owned(),
                id,
                task: case.task,
                checks: serde_json::to_string(&case.checks).unwrap_or_default(),
                source: format!("skill {}", kept.name),
                created_ms: kept.kept_ms,
            });
        }
    }
    Ok(cases)
}

/// One pass: a check run when the model changed, then the oldest run that
/// waits, to its end.
///
/// # Errors
///
/// Returns an error when the store fails.
pub async fn pass(
    stores: &SqliteStores,
    settings: &Settings,
    fresh: &(dyn Fn() -> Settings + Sync),
    brain: Option<&dyn Brain>,
    trials: &dyn Trials,
    now: fn() -> i64,
) -> Result<Pass> {
    note_model(stores, settings, now())?;
    let Some(run) = stores.next_prompt_run()? else {
        return Ok(Pass::Idle);
    };
    let end = |state: &str, note: &str| -> Result<Pass> {
        let end = RunEnd {
            state,
            note: Some(note),
            version: None,
        };
        stores.finish_prompt_run(run.id, end, now())?;
        Ok(Pass::Ended)
    };
    let unmeasured = Verdict::Unmeasured.label();
    let Some(brain) = brain else {
        return end(unmeasured, "the refine loop is off: add a [refine] section");
    };
    if !settings.optimize.is_some_and(|config| config.on) {
        return end(unmeasured, "the prompt optimizer is off");
    }
    let mut report: Report = serde_json::from_str(&run.report).unwrap_or_default();
    if report.cases.is_empty() {
        match pin(stores, settings, brain, &run).await? {
            Ok(pinned) => report = pinned,
            Err(note) => return end(unmeasured, &note),
        }
        if !stores.save_prompt_run(run.id, &serde_json::to_string(&report)?)? {
            return Ok(Pass::Ended);
        }
    } else if report.config != settings.config || report.model != settings.model {
        return end(
            unmeasured,
            "the config or the model changed during the run: start it again",
        );
    } else if report.skills != skills_now(settings) {
        return end(
            unmeasured,
            "the skills changed during the run: start it again",
        );
    }
    let mut step = Step {
        stores,
        run: &run,
        settings,
        fresh,
        trials,
        now,
        done: stores.prompt_trials(run.id)?,
        report,
    };
    match step.go(brain).await? {
        Flow::Stop => Ok(Pass::Ended),
        Flow::End {
            state,
            note,
            version,
        } => {
            stores.save_prompt_run(run.id, &serde_json::to_string(&step.report)?)?;
            let end = RunEnd {
                state,
                note: note.as_deref(),
                version,
            };
            if stores.finish_prompt_run(run.id, end, now())? {
                tracing::info!(run = run.id, kind = %run.kind, state, "a prompt run ended");
            }
            Ok(Pass::Ended)
        }
    }
}

/// The digest of the skills that the trials of `settings` read now. A
/// folder that does not read has a digest of its own, so a run never
/// measures it as unchanged.
fn skills_now(settings: &Settings) -> String {
    crate::skill_evals::skills_digest(settings.skills_dir.as_deref()).unwrap_or_else(|error| {
        tracing::warn!(error = %format!("{error:#}"), "the skills folder of a prompt run does not read");
        String::from("unreadable")
    })
}

/// The report of the first pass of `run`, or the note of an unmeasured
/// run.
async fn pin(
    stores: &SqliteStores,
    settings: &Settings,
    brain: &dyn Brain,
    run: &PromptRun,
) -> Result<Result<Report, String>> {
    let mut report = Report {
        config: settings.config.clone(),
        model: settings.model.clone(),
        skills: skills_now(settings),
        ..Report::default()
    };
    for case in cases(stores)? {
        let Ok(checks) = serde_json::from_str::<Vec<Check>>(&case.checks) else {
            continue;
        };
        let side = Side::from_label(&case.side).unwrap_or_else(|| Side::of(&case.id));
        report.cases.push(RunCase {
            id: case.id,
            side,
            task: case.task,
            checks,
        });
    }
    let (train, held_out) = (report.count(Side::Train), report.count(Side::HeldOut));
    let too_few = if run.kind == MEASURE {
        prompt_gate::too_few_held_out(held_out)
    } else {
        prompt_gate::too_few(train, held_out)
    };
    if let Some(note) = too_few {
        return Ok(Err(note));
    }
    let active = brain.active().await?;
    if run.kind == CHECK {
        if !crate::refine::has_prompt_edit(&active) {
            return Ok(Err(String::from("no prompt edit is active")));
        }
        let control = crate::refine::control_of(&active);
        report.compare(
            arm_text(brain, &control)?,
            ACTIVE,
            arm_text(brain, &active)?,
        );
    } else if run.kind == MEASURE {
        let asked: Report = serde_json::from_str(&run.report)?;
        let Some(system) = asked.owner_system else {
            return Ok(Err(String::from("the run has no text to measure")));
        };
        if active.system.is_some() {
            return Ok(Err(String::from(PROMPT_ACTIVE)));
        }
        let edit = ProfileOverlay {
            system: Some(system),
            ..active.clone()
        };
        report.compare(arm_text(brain, &active)?, EDIT, arm_text(brain, &edit)?);
    } else {
        report.base = Some(arm_text(brain, &active)?);
    }
    Ok(Ok(report))
}

fn arm_text(brain: &dyn Brain, overlay: &ProfileOverlay) -> Result<ArmText> {
    Ok(ArmText {
        overlay: serde_json::to_string(overlay)?,
        chars: brain.chars(overlay),
    })
}

/// Records the model of the trials. When it changed, the open run ends and
/// a check run waits.
fn note_model(stores: &SqliteStores, settings: &Settings, now_ms: i64) -> Result<()> {
    if settings.model.is_empty() {
        return Ok(());
    }
    let known = stores.prompt_meta(MODEL_KEY)?;
    if known.as_deref() == Some(settings.model.as_str()) {
        return Ok(());
    }
    if known.is_some() {
        if let Some(open) = stores.next_prompt_run()? {
            let end = RunEnd {
                state: Verdict::Unmeasured.label(),
                note: Some("the model changed during the run: start it again"),
                version: None,
            };
            stores.finish_prompt_run(open.id, end, now_ms)?;
        }
        if let Some(config) = settings.optimize.filter(|config| config.on) {
            let queued = queue(stores, &config, CHECK, MODEL_CHANGED, None, now_ms)?;
            tracing::info!(?queued, model = %settings.model, "the model changed: the prompt edit is measured again");
        }
    }
    stores.set_prompt_meta(MODEL_KEY, &settings.model)?;
    Ok(())
}

/// What a step decides.
enum Flow {
    /// The run stops for now. The next pass goes on.
    Stop,
    /// The run ends.
    End {
        state: &'static str,
        note: Option<String>,
        version: Option<u64>,
    },
}

impl Flow {
    fn end(state: &'static str, note: impl Into<String>) -> Self {
        Self::End {
            state,
            note: Some(note.into()),
            version: None,
        }
    }
}

/// One run in a pass.
struct Step<'a> {
    stores: &'a SqliteStores,
    run: &'a PromptRun,
    settings: &'a Settings,
    fresh: &'a (dyn Fn() -> Settings + Sync),
    trials: &'a dyn Trials,
    now: fn() -> i64,
    done: Vec<PromptTrial>,
    report: Report,
}

impl Step<'_> {
    async fn go(&mut self, brain: &dyn Brain) -> Result<Flow> {
        let Some(base) = self.report.base.clone() else {
            return Ok(Flow::end(
                Verdict::Unmeasured.label(),
                "the run has no base",
            ));
        };
        if self.run.kind == OPTIMIZE {
            if let Some(flow) = self.fill(&[(BASE, &base.overlay)], Side::Train).await? {
                return Ok(flow);
            }
            if !self.report.diagnosed
                && let Some(flow) = self.diagnose(brain).await?
            {
                return Ok(flow);
            }
            if !self.report.edited
                && let Some(flow) = self.edit(brain, &base).await?
            {
                return Ok(flow);
            }
            if !self.report.screened
                && let Some(flow) = self.screen(&base).await?
            {
                return Ok(flow);
            }
        }
        let survivors: Vec<Candidate> = self
            .report
            .candidates
            .iter()
            .filter(|candidate| candidate.passed)
            .cloned()
            .collect();
        if survivors.is_empty() {
            return Ok(Flow::end(
                Verdict::NoGain.label(),
                "no edit beat the base on the train cases",
            ));
        }
        let mut arms: Vec<(&str, &str)> = vec![(BASE, &base.overlay)];
        arms.extend(
            survivors
                .iter()
                .map(|candidate| (candidate.arm.as_str(), candidate.text.overlay.as_str())),
        );
        if let Some(flow) = self.fill(&arms, Side::HeldOut).await? {
            return Ok(flow);
        }
        // The settings can change during the last trial, after its check.
        // A verdict under old settings never stores a winner.
        if self.moved(&(self.fresh)()) {
            return Ok(Flow::Stop);
        }
        self.judge(brain, &base, &survivors).await
    }

    /// Runs the trials that `arms` lack on the cases of `side`, the arms in
    /// turn. Returns how the run stops, if it does.
    async fn fill(&mut self, arms: &[(&str, &str)], side: Side) -> Result<Option<Flow>> {
        let cases: Vec<(usize, RunCase)> = self
            .report
            .cases_on(side)
            .map(|(n, case)| (n, case.clone()))
            .collect();
        for round in 0..self.run.trials {
            for (case_no, case) in &cases {
                // The arms take turns, so a drift of the model over the run
                // weighs on each alike.
                let turn = usize::try_from(round).unwrap_or(0) % arms.len().max(1);
                let order = arms.iter().cycle().skip(turn).take(arms.len());
                for &(arm, overlay) in order {
                    let id = case_id(*case_no);
                    let have = self
                        .done
                        .iter()
                        .filter(|trial| trial.case_id == id && trial.arm == arm)
                        .count();
                    if have > usize::try_from(round).unwrap_or(usize::MAX) {
                        continue;
                    }
                    if let Some(flow) = self.stop_before_trial() {
                        return Ok(Some(flow));
                    }
                    let trial = self.one(case, &id, side, arm, overlay, round).await;
                    let Some((trial, usage)) = trial else {
                        // The config copy changed before this trial. The
                        // next pass ends the run.
                        return Ok(Some(Flow::Stop));
                    };
                    if !self
                        .stores
                        .record_prompt_trial(self.run.id, &trial, &usage)?
                    {
                        return Ok(Some(Flow::Stop));
                    }
                    self.done.push(trial);
                }
            }
        }
        Ok(None)
    }

    /// Whether the config, the model, the switch or the skills moved
    /// since the run pinned them. The next pass then ends the run.
    fn moved(&self, now: &Settings) -> bool {
        now.config != self.settings.config
            || now.model != self.settings.model
            || !now.optimize.is_some_and(|config| config.on)
            || skills_now(now) != self.report.skills
    }

    /// Why the run stops before its next trial, if it does.
    fn stop_before_trial(&self) -> Option<Flow> {
        let now = (self.fresh)();
        if self.moved(&now) {
            // The next pass reads the new settings and ends the run.
            return Some(Flow::Stop);
        }
        let cap = now.optimize.and_then(|config| config.max_trials)?;
        let made = u32::try_from(self.done.len()).unwrap_or(u32::MAX);
        (made >= cap).then(|| {
            Flow::end(
                Verdict::Unmeasured.label(),
                format!("the run reached max_trials ({cap})"),
            )
        })
    }

    /// Runs one trial and scores it. `None` when the config copy no longer
    /// matches the run.
    async fn one(
        &self,
        case: &RunCase,
        id: &str,
        side: Side,
        arm: &str,
        overlay: &str,
        round: u32,
    ) -> Option<(PromptTrial, Vec<TrialUsage>)> {
        let config = self.settings.optimize.unwrap_or_default();
        let skills = self
            .settings
            .skills_dir
            .clone()
            .unwrap_or_else(|| std::env::temp_dir().join("lg-no-skills"));
        let started_ms = (self.now)();
        let clock = Instant::now();
        let spec = TrialSpec {
            task: &case.task,
            skills: &skills,
            message_id: format!("prompt-{}-{id}-{arm}-{round}", self.run.id),
            timeout_secs: config.timeout_secs,
            max_steps: config.max_steps,
            config: &self.settings.config,
            overlay: Some(overlay),
            // Only the base trials on the train side feed the diagnosis.
            trajectory: arm == BASE && side == Side::Train,
            task_skill: false,
            shelf: false,
            mcp_meta: None,
            target: None,
        };
        let result = self.trials.run(spec).await;
        if result.stale {
            return None;
        }
        let usage = result.usage;
        let trial = PromptTrial {
            case_id: id.to_owned(),
            arm: arm.to_owned(),
            side: side.label().to_owned(),
            round,
            score: case.eval().score(&result.answer, result.status == 0),
            status: result.status,
            rounds: result.rounds,
            tokens: result.tokens,
            ms: u64::try_from(clock.elapsed().as_millis()).unwrap_or(u64::MAX),
            started_ms,
            answer: Some(result.answer),
            trajectory: result.trajectory,
        };
        Some((trial, usage))
    }

    /// The train trials of `arm`, as scores.
    fn train_scores(&self, arm: &str) -> Vec<u32> {
        self.done
            .iter()
            .filter(|trial| trial.arm == arm && trial.side == Side::Train.label())
            .map(|trial| trial.score)
            .collect()
    }

    /// Asks the model why the worst base trials failed.
    async fn diagnose(&mut self, brain: &dyn Brain) -> Result<Option<Flow>> {
        let base_scores = self.train_scores(BASE);
        self.report.base_train_mean = mean(&base_scores);
        let worst = self.worst();
        if worst.is_empty() {
            return Ok(Some(Flow::end(
                Verdict::NoGain.label(),
                "every train trial passed: there is nothing to fix",
            )));
        }
        let failed: Vec<serde_json::Value> = worst
            .iter()
            .map(|(label, trial)| self.trial_brief(label, trial, true))
            .collect();
        let earlier = self.history()?;
        let brief = serde_json::json!({"failed_trials": failed, "earlier_runs": earlier});
        let answer = brain
            .diagnose(&serde_json::to_string_pretty(&brief)?)
            .await?;
        self.report.hypotheses = hypotheses(&answer);
        self.report.diagnosed = true;
        self.save()?;
        if self.report.hypotheses.is_empty() {
            return Ok(Some(Flow::end(
                Verdict::NoGain.label(),
                "the diagnosis named no cause",
            )));
        }
        Ok(None)
    }

    /// The lowest base train trials below a full score, at most
    /// [`MAX_DIAGNOSED`], with their labels `t<n>`.
    fn worst(&self) -> Vec<(String, &PromptTrial)> {
        let mut base: Vec<&PromptTrial> = self
            .done
            .iter()
            .filter(|trial| {
                trial.arm == BASE && trial.side == Side::Train.label() && trial.score < FULL
            })
            .collect();
        base.sort_by_key(|trial| trial.score);
        base.into_iter()
            .take(MAX_DIAGNOSED)
            .enumerate()
            .map(|(n, trial)| (format!("t{}", n + 1), trial))
            .collect()
    }

    /// One trial for a brief: its case, its score, its answer and, with
    /// `trajectory`, its trajectory.
    fn trial_brief(&self, label: &str, trial: &PromptTrial, trajectory: bool) -> serde_json::Value {
        let case = self
            .report
            .cases
            .iter()
            .enumerate()
            .find(|(n, _)| case_id(*n) == trial.case_id)
            .map(|(_, case)| case);
        let mut value = serde_json::json!({
            "id": label,
            "task": case.map(|case| case.task.as_str()),
            "checks": case.map(|case| &case.checks),
            "score": trial.score,
            "ended": trial.status == 0,
            "answer": trial.answer.as_deref().map(|text| clip(text, ANSWER_CHARS)),
        });
        if trajectory {
            value["trajectory"] = serde_json::json!(
                trial
                    .trajectory
                    .as_deref()
                    .map(|text| clip(text, TRAJECTORY_CHARS))
            );
        }
        value
    }

    /// The train-only view of the newest earlier optimize runs.
    fn history(&self) -> Result<Vec<serde_json::Value>> {
        let runs = self.stores.prompt_runs(HISTORY.saturating_mul(2))?;
        Ok(runs
            .iter()
            .filter(|run| run.id != self.run.id && run.kind == OPTIMIZE && !run.is_open())
            .filter_map(|run| serde_json::from_str::<Report>(&run.report).ok())
            .filter(|report| report.diagnosed)
            .take(usize::try_from(HISTORY).unwrap_or(usize::MAX))
            .map(|report| report.train_view())
            .collect())
    }

    /// Writes one edit for each of the top `k` causes that are not
    /// knowledge.
    async fn edit(&mut self, brain: &dyn Brain, base: &ArmText) -> Result<Option<Flow>> {
        let overlay: ProfileOverlay = serde_json::from_str(&base.overlay)?;
        let worst = self.worst();
        let k = usize::try_from(self.run.k).unwrap_or(usize::MAX);
        let chosen: Vec<(usize, Hypothesis)> = self
            .report
            .hypotheses
            .iter()
            .enumerate()
            .filter(|(_, hypothesis)| hypothesis.kind != Kind::Knowledge)
            .take(k)
            .map(|(n, hypothesis)| (n, hypothesis.clone()))
            .collect();
        let mut briefs = Vec::with_capacity(chosen.len());
        for (n, hypothesis) in chosen {
            let shown: Vec<serde_json::Value> = worst
                .iter()
                .filter(|(label, _)| {
                    hypothesis.trials.is_empty() || hypothesis.trials.contains(label)
                })
                .take(5)
                .map(|(label, trial)| self.trial_brief(label, trial, false))
                .collect();
            let evidence = format!(
                "Cause ({kind}): {label}\n{cause}\n\nFailed trials:\n{trials}",
                kind = serde_json::to_string(&hypothesis.kind)?.trim_matches('"'),
                label = hypothesis.label,
                cause = hypothesis.cause,
                trials = serde_json::to_string_pretty(&shown)?,
            );
            briefs.push((n, hypothesis.label.clone(), evidence));
        }
        for (n, label, evidence) in briefs {
            match brain.edit(&overlay, &evidence).await {
                Ok(Some(edit)) => {
                    let arm = format!("c{}", self.report.candidates.len());
                    self.report.candidates.push(Candidate {
                        arm,
                        hypothesis: Some(n),
                        text: arm_text(brain, &edit)?,
                        train_mean: None,
                        passed: false,
                    });
                }
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(error = %format!("{error:#}"), cause = %label, "an edit was not written");
                }
            }
        }
        self.report.edited = true;
        self.save()?;
        if self.report.candidates.is_empty() {
            let note = if self
                .report
                .hypotheses
                .iter()
                .all(|hypothesis| hypothesis.kind == Kind::Knowledge)
            {
                "every cause is knowledge: teach it as a memory fact, not a prompt rule"
            } else {
                "the proposer wrote no edit"
            };
            return Ok(Some(Flow::end(Verdict::NoGain.label(), note)));
        }
        Ok(None)
    }

    /// Runs each edit on the train cases, and keeps the best two that beat
    /// the base, or tie it with a shorter prompt.
    async fn screen(&mut self, base: &ArmText) -> Result<Option<Flow>> {
        let arms: Vec<(String, String)> = self
            .report
            .candidates
            .iter()
            .map(|candidate| (candidate.arm.clone(), candidate.text.overlay.clone()))
            .collect();
        let borrowed: Vec<(&str, &str)> = arms
            .iter()
            .map(|(arm, overlay)| (arm.as_str(), overlay.as_str()))
            .collect();
        if let Some(flow) = self.fill(&borrowed, Side::Train).await? {
            return Ok(Some(flow));
        }
        let base_scores = self.train_scores(BASE);
        let mut passing: Vec<usize> = Vec::new();
        for n in 0..self.report.candidates.len() {
            let scores = self.train_scores(&self.report.candidates[n].arm);
            let candidate = &mut self.report.candidates[n];
            candidate.train_mean = mean(&scores);
            if prompt_gate::screen(&scores, &base_scores, candidate.text.chars, base.chars) {
                passing.push(n);
            }
        }
        passing.sort_by(|&a, &b| {
            let (a, b) = (&self.report.candidates[a], &self.report.candidates[b]);
            b.train_mean
                .cmp(&a.train_mean)
                .then(a.text.chars.cmp(&b.text.chars))
        });
        for n in passing.into_iter().take(MAX_SURVIVORS) {
            self.report.candidates[n].passed = true;
        }
        self.report.screened = true;
        self.save()?;
        Ok(None)
    }

    /// Judges each survivor on the held-out cases, and stores the winner.
    async fn judge(
        &mut self,
        brain: &dyn Brain,
        base: &ArmText,
        survivors: &[Candidate],
    ) -> Result<Flow> {
        let held_out: Vec<String> = self
            .report
            .cases_on(Side::HeldOut)
            .map(|(n, _)| case_id(n))
            .collect();
        let silent = |arm: &str| {
            !self.done.iter().any(|trial| {
                trial.arm == arm && trial.side == Side::HeldOut.label() && trial.status == 0
            })
        };
        if silent(BASE) {
            return Ok(Flow::end(
                Verdict::Unmeasured.label(),
                "no held-out trial of the base ended with an answer",
            ));
        }
        let scores = |arm: &str, case: &str| -> Vec<u32> {
            self.done
                .iter()
                .filter(|trial| trial.arm == arm && trial.case_id == case)
                .map(|trial| trial.score)
                .collect()
        };
        let mut judged = Vec::new();
        for candidate in survivors {
            let cases: Vec<CaseScores> = held_out
                .iter()
                .map(|case| CaseScores {
                    candidate: scores(&candidate.arm, case),
                    base: scores(BASE, case),
                })
                .collect();
            let judgement = if silent(&candidate.arm) {
                prompt_gate::judge(&[], self.run.trials, self.run.margin, 0, 0)
            } else {
                prompt_gate::judge(
                    &cases,
                    self.run.trials,
                    self.run.margin,
                    candidate.text.chars,
                    base.chars,
                )
            };
            self.report.held_out.push(HeldOut {
                arm: candidate.arm.clone(),
                verdict: judgement.verdict.label().to_owned(),
                fixed: judgement.fixed,
                broken: judgement.broken,
                candidate_mean: judgement.candidate_mean,
                base_mean: judgement.base_mean,
            });
            judged.push((candidate, judgement));
        }
        // A gain beats a trim. Two gains rank by fixed minus broken, then
        // by the shorter prompt.
        judged.sort_by(|(a, x), (b, y)| {
            rank(y.verdict)
                .cmp(&rank(x.verdict))
                .then(y.net().cmp(&x.net()))
                .then(a.text.chars.cmp(&b.text.chars))
        });
        let Some((best, judgement)) = judged.first() else {
            return Ok(Flow::end(Verdict::Unmeasured.label(), "no edit was judged"));
        };
        let state = judgement.verdict.label();
        if self.run.kind == CHECK {
            let note = (!judgement.verdict.adoptable()).then(|| {
                format!(
                    "this prompt edit no longer helps on {}",
                    self.settings.model
                )
            });
            return Ok(Flow::End {
                state,
                note,
                version: None,
            });
        }
        // The owner has the text of a measure, so no version is stored.
        if self.run.kind == MEASURE || !judgement.verdict.adoptable() {
            return Ok(Flow::End {
                state,
                note: None,
                version: None,
            });
        }
        let overlay: ProfileOverlay = serde_json::from_str(&best.text.overlay)?;
        let version = brain.store(&overlay).await?;
        self.report.winner = Some(best.arm.clone());
        Ok(Flow::End {
            state,
            note: None,
            version: Some(version),
        })
    }

    fn save(&self) -> Result<()> {
        self.stores
            .save_prompt_run(self.run.id, &serde_json::to_string(&self.report)?)?;
        Ok(())
    }
}

/// The order of the verdicts for the winner.
const fn rank(verdict: Verdict) -> u8 {
    match verdict {
        Verdict::Gain => 3,
        Verdict::Trim => 2,
        Verdict::NoGain => 1,
        Verdict::Unmeasured => 0,
    }
}

/// The id of the case at `n` in the pinned list.
fn case_id(n: usize) -> String {
    format!("k{n}")
}

/// The mean of `scores`, or `None` when it is empty.
fn mean(scores: &[u32]) -> Option<u32> {
    let n = u64::try_from(scores.len()).ok().filter(|&n| n > 0)?;
    let sum: u64 = scores.iter().map(|&score| u64::from(score)).sum();
    u32::try_from(sum / n).ok()
}

/// `text` cut to at most `max` characters: its head and its tail.
fn clip(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_owned();
    }
    let half = max / 2;
    let head: String = text.chars().take(half).collect();
    let tail: String = text.chars().skip(count - half).collect();
    format!("{head}\n[... {} characters cut ...]\n{tail}", count - max)
}

/// The hypotheses in the answer of the diagnosis: the first JSON array in
/// it, at most [`MAX_HYPOTHESES`]. An answer that does not parse names
/// none.
fn hypotheses(answer: &str) -> Vec<Hypothesis> {
    let (Some(start), Some(end)) = (answer.find('['), answer.rfind(']')) else {
        return Vec::new();
    };
    let Some(json) = answer.get(start..=end) else {
        return Vec::new();
    };
    let parsed: Vec<serde_json::Value> = serde_json::from_str(json).unwrap_or_default();
    parsed
        .into_iter()
        .filter_map(|value| serde_json::from_value::<Hypothesis>(value).ok())
        .filter(|hypothesis| !hypothesis.label.trim().is_empty())
        .take(MAX_HYPOTHESES)
        .collect()
}

#[cfg(test)]
mod tests;
