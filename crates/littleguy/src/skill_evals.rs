//! The evals of skill drafts (ADR `a-skill-proves-its-gain`).
//!
//! A task beside the daemon loop takes the oldest eval run that waits. It
//! runs each case of the run in fresh trials, with the skill and without
//! it, and records each trial. Then `littleguy_core::skill_gate` decides
//! the verdict from the scores alone.
//!
//! A trial is a child process, `lg run --trial`, on a fresh database in a
//! temp folder of its own. It reads the config file of the agent with the
//! same model flags, and a skills folder of its arm. Every run of a trial
//! may only read, so a trial changes nothing outside its folder. The
//! sealed house keys are copied beside its database, so it reaches the
//! same model.
//!
//! The arms of a draft: `with` is the skills folder of the agent with the
//! draft written in it, and `without` is the folder as it is. A draft that
//! revises a skill so runs against the old text. The arms of an accepted
//! skill: `with` is the folder as it is, and `without` is the folder with
//! the skill retired.
//!
//! A comparison of the skill modes (ADR `a-metaskill-writes-the-skill`):
//! `with` is the folder without its procedure skills, where each op gets a
//! task skill from the metaskill, and `without` is the folder as it is, in
//! shelf mode.
//!
//! A lesson draft of zerg (ADR `lessons-prove-their-gain`): both arms are
//! the folder as it is, and each trial passes the `_meta` fields of its
//! arm to `lg run --mcp-meta`. The gateway of zerg serves the lesson by
//! them, so the gateway makes the difference between the arms. A lesson
//! run has no vet: zerg vets its side.
//!
//! A run that stops, at the daily cap or with the daemon, keeps its trials.
//! The next pass runs only the trials that it lacks.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use autumn_harvest_agent::BoxFuture;
use littleguy_core::config::SkillEvalsConfig;
use littleguy_core::mcp_meta::McpMeta;
use littleguy_core::metaskill_gate;
use littleguy_core::real_gate;
use littleguy_core::skill_gate::{self, CaseScores, EvalCase};
use littleguy_stores::SqliteStores;
use littleguy_stores::metaskill_edits::{self, METASKILL, edit_of_run};
use littleguy_stores::skill_evals::{
    Arm, DRAFT, Ending, EvalRun, LESSON, LoadObservation, MODES, SKILL as KEPT_SKILL, Trial,
    TrialUsage,
};
use littleguy_stores::skill_vets::NewVet;
use tokio::sync::watch;

/// How often the task looks for a run that waits.
pub const POLL: Duration = Duration::from_secs(20);

/// The meta key of the model that the last runs used.
pub const MODEL_KEY: &str = "model";

/// The reason of the re-runs that a change of the model queues.
pub const MODEL_CHANGED: &str = "model changed";

/// The meta key of the routing fingerprint of the context gate.
#[cfg(feature = "gate")]
const ROUTING_KEY: &str = "routing";

/// The reason of the re-runs that a change of the routing queues.
#[cfg(feature = "gate")]
pub const ROUTING_CHANGED: &str = "routing changed";

/// The note of a run that waits for the daily cap.
pub const AT_THE_CAP: &str = "waits for the daily trial cap";

/// What the task needs to run the evals. The daemon sends a new one at
/// each reload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// `[skills.evals]`.
    pub evals: SkillEvalsConfig,
    /// The skills folder of the agent.
    pub skills_dir: Option<PathBuf>,
    /// The model of the agent, as `<provider>:<name>`. A change queues a
    /// re-run of each kept skill.
    pub model: String,
    /// The digest of the config that the trials read, or empty with none.
    /// A run pins it with its skills folder, so no run mixes trials of two
    /// configs.
    pub config: String,
    /// The vet of each draft before its evals (ADR
    /// `a-skill-is-vetted-for-its-use`).
    pub vet: VetSettings,
    /// The past work that gives the cases from real messages (ADR
    /// `skill-cases-come-from-real-work`).
    #[cfg(feature = "session-cases")]
    pub work: crate::session_cases::Source,
}

#[cfg(feature = "session-cases")]
impl Settings {
    /// The past work to look for cases in, or `None` when a run would add
    /// no case from it.
    fn past_work(&self) -> Option<&dyn crate::session_cases::Work> {
        self.work
            .get()
            .filter(|_| self.evals.on && self.evals.session_cases > 0)
    }
}

/// The state of a run that the vet flagged. The draft waits for the owner,
/// and no trial runs.
pub const FLAGGED: &str = "flagged";

/// The vet settings of the eval task.
#[derive(Clone)]
pub struct VetSettings {
    /// `[skills.vet] on`.
    pub on: bool,
    /// The model of the vet call. `None` flags every draft that has a
    /// sensitive operation.
    pub model: Option<Arc<dyn autumn_harvest_agent::AgentModel>>,
}

impl Default for VetSettings {
    fn default() -> Self {
        Self {
            on: true,
            model: None,
        }
    }
}

impl std::fmt::Debug for VetSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VetSettings")
            .field("on", &self.on)
            .field(
                "model",
                &self.model.as_ref().and_then(|model| model.model_id()),
            )
            .finish()
    }
}

impl PartialEq for VetSettings {
    fn eq(&self, other: &Self) -> bool {
        self.on == other.on
            && match (&self.model, &other.model) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
    }
}

impl Eq for VetSettings {}

/// The copy of the running config that the trials read. A reload writes
/// it again: the text that the reload accepted, with each section that
/// waits for a restart taken from the file that the daemon started with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigCopy {
    /// The copy that the trials read.
    pub to: PathBuf,
    /// The text of the config file when the daemon started.
    pub started: String,
}

impl ConfigCopy {
    /// Writes the copy from `accepted`, the text of the last reload, and
    /// returns the digest of the copy. With no reload yet, or a text that
    /// does not parse, the copy keeps its text. It never reads the config
    /// file again, which may have changed since the reload.
    fn refresh(&self, accepted: Option<&str>) -> String {
        let running =
            accepted.map(|reloaded| littleguy_core::reload::running_text(&self.started, reloaded));
        match running {
            None => {}
            Some(Ok(text)) => {
                // A trial may read the copy now, so the new text moves in
                // whole.
                let next = self.to.with_extension("toml.next");
                let written =
                    std::fs::write(&next, &text).and_then(|()| std::fs::rename(&next, &self.to));
                if let Err(error) = written {
                    tracing::warn!(%error, "the config copy of the skill evals did not update");
                }
            }
            Some(Err(error)) => {
                tracing::warn!(%error, "the config copy of the skill evals keeps its text");
            }
        }
        std::fs::read(&self.to).map_or_else(|_| String::new(), |bytes| digest([bytes.as_slice()]))
    }
}

/// The SHA-256 of `parts`, each with its length first, in hex.
pub fn digest<'a>(parts: impl IntoIterator<Item = &'a [u8]>) -> String {
    use sha2::Digest as _;
    use std::fmt::Write as _;
    let mut hash = sha2::Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part);
    }
    hash.finalize()
        .iter()
        .fold(String::with_capacity(64), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

/// The digest of the text of one skill: its description and its body. A
/// gain validates the text that its trials measured, so a later edit of
/// the skill, by the owner or by a script refresh, ends the validation.
#[must_use]
pub fn text_digest(description: &str, body: &str) -> String {
    digest([description.as_bytes(), body.as_bytes()])
}

/// The text digest of the skill `name` in `dir`, or empty when it does not
/// load.
fn measured_text(dir: &Path, name: &str) -> String {
    crate::skills::load(dir)
        .ok()
        .and_then(|shelf| shelf.skills.into_iter().find(|skill| skill.name == name))
        .map(|skill| text_digest(&skill.description, &skill.body))
        .unwrap_or_default()
}

/// The digest of the skills in `dir`, by name: each name, description,
/// category and body. A prompt run pins it, so a skill that changes during
/// the run ends the run rather than counts as a prompt edit (littleguy ADR
/// `a-prompt-edit-proves-itself`). A missing folder has no skills.
///
/// # Errors
///
/// Returns an error when the folder does not read.
#[cfg(feature = "prompt-optimizer")]
pub fn skills_digest(dir: Option<&Path>) -> Result<String> {
    let Some(dir) = dir.filter(|dir| dir.exists()) else {
        return Ok(digest([]));
    };
    let mut skills = crate::skills::load(dir)?.skills;
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(digest(skills.iter().flat_map(|skill| {
        [
            skill.name.as_bytes(),
            skill.description.as_bytes(),
            skill.category.as_deref().unwrap_or_default().as_bytes(),
            skill.body.as_bytes(),
        ]
    })))
}

/// The basis of a run: the digest of the config of `settings` and of the
/// skills in each folder of `dirs`, by name. The folders are the arms that
/// the trials read, not the folder of the agent, which may change while
/// they are made. A trial reads the config and its arm, so a change of
/// either changes what a run measures. The category counts too, since the
/// context gate groups the skills by it.
fn basis(settings: &Settings, dirs: &[&Path]) -> Result<String> {
    let mut folders = Vec::with_capacity(dirs.len());
    for dir in dirs {
        let mut skills = crate::skills::load(dir)?.skills;
        skills.sort_by(|a, b| a.name.cmp(&b.name));
        folders.push(skills);
    }
    let counts: Vec<[u8; 8]> = folders
        .iter()
        .map(|skills| (skills.len() as u64).to_le_bytes())
        .collect();
    // In `metaskill` mode a trial writes its task skills from the
    // metaskill of its arm, so the metaskill counts too. A folder with no
    // metaskill file adds nothing, so the basis of such a run stays as it
    // was before the metaskill.
    let metaskills: Vec<String> = dirs
        .iter()
        .filter(|dir| crate::metaskill::path(dir).exists())
        .map(|dir| crate::metaskill::load(dir).map(|metaskill| metaskill.digest))
        .collect::<Result<_>>()?;
    let mut parts: Vec<&[u8]> = vec![settings.config.as_bytes()];
    parts.extend(metaskills.iter().map(String::as_bytes));
    for (skills, count) in folders.iter().zip(&counts) {
        // The count of each folder marks where it ends.
        parts.push(count);
        for skill in skills {
            parts.extend([
                skill.name.as_bytes(),
                skill.description.as_bytes(),
                skill.category.as_deref().unwrap_or_default().as_bytes(),
                skill.body.as_bytes(),
            ]);
        }
    }
    Ok(digest(parts))
}

/// The note of a run that a reload of the config paused between trials.
pub const CONFIG_CHANGED: &str = "the config changed";

/// The reason of the re-run of a run whose skills folder or config
/// changed between its trials.
pub const BASIS_CHANGED: &str = "skills or config changed";

/// How to start `lg run` as the agent: its program, the model flags and
/// the config file of `lg serve`, and the database whose house keys a
/// trial copies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    /// The `lg` program.
    pub exe: PathBuf,
    /// The flags of `lg serve` that `lg run` takes too.
    pub args: Vec<OsString>,
    /// The database of the agent.
    pub db: PathBuf,
    /// The copy of the running config. Each trial reads its own copy of
    /// it, and checks it against the config of its run.
    pub config: Option<PathBuf>,
}

/// One trial to run.
#[derive(Debug, Clone)]
pub struct TrialSpec<'a> {
    /// The task, as one message.
    pub task: &'a str,
    /// The skills folder of the arm.
    pub skills: &'a Path,
    /// The message id of the task.
    pub message_id: String,
    /// The cap of the trial, in seconds.
    pub timeout_secs: u64,
    /// The tool rounds of the trial.
    pub max_steps: u32,
    /// The digest of the config that the run pinned.
    pub config: &'a str,
    /// The overlay JSON that the trial runs under, for a trial of the
    /// prompt optimizer. `None` runs the config profile.
    pub overlay: Option<&'a str>,
    /// Whether the trial keeps its trajectory, in ATIF.
    pub trajectory: bool,
    /// Whether each op of the trial gets a task skill from the metaskill
    /// of its skills folder (ADR `a-metaskill-writes-the-skill`).
    pub task_skill: bool,
    /// Whether the trial keeps the shelf of skills and writes no task
    /// skill, whatever the mode of the agent. The shelf arm of a
    /// comparison of the skill modes uses it.
    pub shelf: bool,
    /// The `_meta` fields of each MCP call of the trial, for a trial of a
    /// lesson (ADR `lessons-prove-their-gain`). `None` adds none.
    pub mcp_meta: Option<&'a McpMeta>,
    /// The skill that the trial measures, by name. The runner reads whether
    /// the trial loaded it. `None` reads nothing. The trial never sees it.
    pub target: Option<&'a str>,
}

/// What one trial left.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrialResult {
    /// The answer on stdout.
    pub answer: String,
    /// The exit status, or -1 when the process did not start or end.
    pub status: i32,
    /// The tool rounds, when the last line of stderr says.
    pub rounds: Option<u64>,
    /// The tokens, when it says.
    pub tokens: Option<u64>,
    /// The model calls, from the cost ledger of the trial.
    pub usage: Vec<TrialUsage>,
    /// The config copy no longer matched the run, so the trial did not
    /// start.
    pub stale: bool,
    /// The trajectory of the trial in ATIF JSON, when the spec asked for
    /// it and `lg run` wrote it.
    pub trajectory: Option<String>,
    /// Whether the trial loaded the target of its spec. `None` is unknown.
    pub skill_load: Option<LoadObservation>,
    /// How long the trial ran, without the reads after its end. `None`
    /// leaves the time to the caller.
    pub took: Option<Duration>,
}

/// Runs a trial. The process runner starts `lg run`. A test gives its own.
pub trait Trials: Send + Sync {
    /// Runs `spec` to its end.
    fn run<'a>(&'a self, spec: TrialSpec<'a>) -> BoxFuture<'a, TrialResult>;
}

/// The model of a config, as a label, from the flags of `lg serve`.
pub type ModelLabel = Arc<dyn Fn(&littleguy_core::ModelConfig) -> String + Send + Sync>;

/// The link of the daemon to its eval task: how to start a trial, and the
/// settings that the daemon sends at each reload.
pub struct Link {
    launch: Launch,
    label: ModelLabel,
    copy: Option<ConfigCopy>,
    tx: watch::Sender<Settings>,
    rx: Option<watch::Receiver<Settings>>,
    /// The settings of the prompt optimizer, which runs its trials the
    /// same way (ADR `a-prompt-edit-proves-itself`).
    #[cfg(feature = "prompt-optimizer")]
    prompts: watch::Sender<crate::prompt_evals::Settings>,
    /// The refine state of the prompt optimizer.
    #[cfg(feature = "prompt-optimizer")]
    brain: crate::prompt_evals::SharedBrain,
    /// Whether the prompt optimizer started.
    #[cfg(feature = "prompt-optimizer")]
    prompts_started: bool,
}

impl std::fmt::Debug for Link {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Link")
            .field("launch", &self.launch)
            .finish_non_exhaustive()
    }
}

impl Link {
    /// A link that starts trials with `launch` and names the model with
    /// `label`.
    #[must_use]
    pub fn new(launch: Launch, label: ModelLabel) -> Self {
        let (tx, rx) = watch::channel(Settings {
            evals: SkillEvalsConfig::default(),
            skills_dir: None,
            model: String::new(),
            config: String::new(),
            vet: VetSettings::default(),
            #[cfg(feature = "session-cases")]
            work: crate::session_cases::Source::default(),
        });
        Self {
            launch,
            label,
            copy: None,
            tx,
            rx: Some(rx),
            #[cfg(feature = "prompt-optimizer")]
            prompts: watch::channel(crate::prompt_evals::Settings::default()).0,
            #[cfg(feature = "prompt-optimizer")]
            brain: Arc::default(),
            #[cfg(feature = "prompt-optimizer")]
            prompts_started: false,
        }
    }

    /// Sends the past work of the assistant. Each later
    /// [`Self::update`] keeps it.
    #[cfg(feature = "session-cases")]
    pub fn set_work(&self, work: crate::session_cases::Source) {
        self.tx.send_if_modified(|current| {
            let changed = current.work != work;
            current.work = work;
            changed
        });
    }

    /// The link with the copy of the config that its trials read.
    #[must_use]
    pub fn with_config_copy(mut self, copy: Option<ConfigCopy>) -> Self {
        self.copy = copy;
        self
    }

    /// Writes the config copy from `accepted`, the text of the last
    /// reload, and returns its digest, or an empty one with no copy.
    #[must_use]
    pub fn config_digest(&self, accepted: Option<&str>) -> String {
        self.copy
            .as_ref()
            .map(|copy| copy.refresh(accepted))
            .unwrap_or_default()
    }

    /// Writes the config copy from `accepted`, the text that the last
    /// reload accepted, and sends the settings of `config`, the skills
    /// folder `dir` and the model of the vet, when they changed.
    pub fn update(
        &self,
        config: &littleguy_core::Config,
        accepted: Option<&str>,
        dir: Option<PathBuf>,
        vet: Option<Arc<dyn autumn_harvest_agent::AgentModel>>,
    ) {
        let settings = Settings {
            evals: config.skills.evals,
            skills_dir: dir,
            model: (self.label)(&config.model),
            config: self.config_digest(accepted),
            vet: VetSettings {
                on: config.skills.vet.on,
                model: vet,
            },
            #[cfg(feature = "session-cases")]
            work: self.tx.borrow().work.clone(),
        };
        #[cfg(feature = "prompt-optimizer")]
        {
            let prompts = crate::prompt_evals::Settings {
                optimize: config
                    .refine
                    .as_ref()
                    .map(littleguy_core::RefineConfig::optimize),
                evals: config.skills.evals,
                improve: config.skills.improve,
                skills_dir: settings.skills_dir.clone(),
                model: settings.model.clone(),
                config: settings.config.clone(),
            };
            self.prompts.send_if_modified(|current| {
                let changed = *current != prompts;
                if changed {
                    *current = prompts;
                }
                changed
            });
        }
        self.tx.send_if_modified(|current| {
            let changed = *current != settings;
            if changed {
                *current = settings;
            }
            changed
        });
    }

    /// Sets the refine state that the prompt optimizer reads, after each
    /// open or reload of the `[refine]` section.
    #[cfg(feature = "prompt-optimizer")]
    pub fn set_brain(&self, brain: Option<Arc<dyn crate::prompt_evals::Brain>>) {
        if let Ok(mut slot) = self.brain.write() {
            *slot = brain;
        }
    }

    /// Starts the prompt optimizer on `stores`, once.
    #[cfg(feature = "prompt-optimizer")]
    pub fn start_prompts(
        &mut self,
        stores: Arc<SqliteStores>,
    ) -> Option<tokio::task::JoinHandle<()>> {
        if self.prompts_started {
            return None;
        }
        self.prompts_started = true;
        let task = crate::prompt_evals::Task {
            stores,
            brain: Arc::clone(&self.brain),
            trials: Arc::new(Process::new(self.launch.clone())),
        };
        Some(tokio::spawn(crate::prompt_evals::run_forever(
            task,
            self.prompts.subscribe(),
        )))
    }

    /// Starts the eval task on `stores`, once.
    pub fn start(&mut self, stores: Arc<SqliteStores>) -> Option<tokio::task::JoinHandle<()>> {
        let rx = self.rx.take()?;
        let trials: Arc<dyn Trials> = Arc::new(Process::new(self.launch.clone()));
        Some(tokio::spawn(run_forever(stores, rx, trials)))
    }
}

/// What a pass did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pass {
    /// No run waits.
    Idle,
    /// A run ended, or was skipped. Another may wait.
    Ended,
    /// A run waits for the daily cap.
    AtCap,
    /// A revision or a close superseded the run mid-way.
    Superseded,
}

/// Runs the evals beside the loop, for as long as the daemon runs. A pass
/// that fails only logs, and the next one tries again.
pub async fn run_forever(
    stores: Arc<SqliteStores>,
    mut settings: watch::Receiver<Settings>,
    trials: Arc<dyn Trials>,
) {
    // A run that the last daemon left mid-way goes on where it stopped.
    if let Err(error) = stores.requeue_running_eval_runs() {
        tracing::warn!(%error, "the eval runs that ran were not put back");
    }
    loop {
        let current = settings.borrow_and_update().clone();
        // A pass reads the eval settings again before each trial, so an
        // owner who turns the evals off or lowers the cap stops it.
        let latest = settings.clone();
        let fresh = move || latest.borrow().clone();
        // A trial waits on a model, and answers no request. The pass holds
        // the Sprite until it ends.
        let pass = crate::sprite_task::while_busy(pass(
            &stores,
            &current,
            &fresh,
            trials.as_ref(),
            now_ms,
        ))
        .await;
        let wait = match pass {
            Ok(Pass::Ended | Pass::Superseded) => continue,
            Ok(Pass::Idle | Pass::AtCap) => POLL,
            Err(error) => {
                tracing::warn!(error = %format!("{error:#}"), "an eval pass failed");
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

/// The note of a run that stopped because the owner turned the evals off.
const EVALS_OFF: &str = "the evals were turned off";

/// One pass: a re-run of every kept skill when the model changed, then
/// the oldest run that waits, to its end or to the daily cap.
///
/// # Errors
///
/// Returns an error when the store or a skills folder fails.
pub async fn pass(
    stores: &SqliteStores,
    settings: &Settings,
    fresh: &(dyn Fn() -> Settings + Sync),
    trials: &dyn Trials,
    now: fn() -> i64,
) -> Result<Pass> {
    let Some(run) = next_run(stores, settings, now).await? else {
        return Ok(Pass::Idle);
    };
    if let Some(stop) = ready_draft(stores, &run, settings, now).await? {
        return Ok(stop);
    }
    if !settings.evals.on {
        stores.skip_eval_run(run.id, now())?;
        return Ok(Pass::Ended);
    }
    let config = settings.evals;
    if !stores.start_eval_run(run.id, config.trials, config.margin())? {
        return Ok(Pass::Superseded);
    }
    let unmeasured = |note: &str| -> Result<Pass> {
        let ending = Ending {
            state: skill_gate::Verdict::Unmeasured.label(),
            with_mean: None,
            without_mean: None,
            note: Some(note),
        };
        finish(stores, &run, ending, now())?;
        Ok(Pass::Ended)
    };
    let mut cases: Vec<EvalCase> = serde_json::from_str(&run.evals).unwrap_or_default();
    if cases.is_empty() {
        return unmeasured("it has no eval cases");
    }
    // The cases of the author come first, so the number of each stays.
    let written = cases.len();
    cases.extend(session_evals(stores, &run, config)?);
    let Some(dir) = settings.skills_dir.as_deref() else {
        return unmeasured("the agent has no skills folder");
    };
    let (arms, basis) = match prepare(stores, &run, settings, dir, now) {
        Ok(prepared) => prepared,
        Err(note) => return unmeasured(note),
    };
    // A run that resumes after a pause measures the same folder and config
    // as its first trials, or starts again.
    if !stores.pin_eval_run_basis(run.id, &basis, BASIS_CHANGED, now())? {
        tracing::info!(run = run.id, skill = %run.name, "the skills or the config changed: the eval run starts again");
        return Ok(Pass::Superseded);
    }
    let mut done = stores.eval_run_trials(run.id)?;
    for round in 0..config.trials {
        for (case_no, case) in (0_u32..).zip(&cases) {
            // The arms alternate, so a drift of the model over the run
            // weighs on both alike.
            let order = if round % 2 == 0 {
                [Arm::With, Arm::Without]
            } else {
                [Arm::Without, Arm::With]
            };
            for arm in order {
                let have = done
                    .iter()
                    .filter(|trial| trial.case_no == case_no && trial.arm == arm)
                    .count();
                if have > usize::try_from(round).unwrap_or(usize::MAX) {
                    continue;
                }
                if let Some(stop) = stop_before_trial(stores, run.id, settings, fresh, now())? {
                    return Ok(stop);
                }
                let slot = Slot {
                    run: run.id,
                    case_no,
                    case,
                    arm,
                    round,
                    target: target_of(&run),
                };
                let Some((trial, result)) = one_trial(trials, &slot, &arms, settings, now).await
                else {
                    // A reload came after the check before this trial. The
                    // next pass pins the run again.
                    stores.pause_eval_run(run.id, CONFIG_CHANGED)?;
                    return Ok(Pass::Superseded);
                };
                if !stores.record_skill_trial(run.id, &trial, &result.usage)? {
                    return Ok(Pass::Superseded);
                }
                count_trial(&run.name, &trial);
                done.push(trial);
            }
        }
    }
    if let Some(note) = silent_side(&done) {
        return unmeasured(note);
    }
    let ended = verdict_of(stores, &run, &done, &cases, written, config)?;
    if let Some(evidence) = ended.evidence {
        stores.set_eval_run_evidence(run.id, evidence.label())?;
    }
    // A run restarts on a model change, so its trials ran on this model.
    // The `with` arm holds the text that they measured.
    stores.set_eval_run_model(run.id, &settings.model, &arms.measured(&run.name))?;
    let ending = Ending {
        state: ended.verdict.label(),
        with_mean: ended.with_mean,
        without_mean: ended.without_mean,
        note: ended.note.as_deref(),
    };
    finish(stores, &run, ending, now())?;
    Ok(Pass::Ended)
}

/// Counts one `trial` of the skill `name`, with its score and its time.
fn count_trial(name: &str, trial: &Trial) {
    crate::telemetry::metrics::skill_trial(
        name,
        crate::telemetry::Trial {
            arm: trial.arm.label(),
            score: trial.score,
            ok: trial.status == 0,
            ms: trial.ms,
            load: trial.skill_load.map_or("unknown", LoadObservation::label),
        },
    );
}

/// Ends `run` as `ending` says, and counts its verdict. A run that a newer
/// one replaced has ended already, and counts nothing.
fn finish(stores: &SqliteStores, run: &EvalRun, ending: Ending<'_>, now_ms: i64) -> Result<()> {
    let verdict = ending.state;
    let ended = stores.finish_eval_run(run.id, ending, now_ms)?;
    if ended {
        tracing::info!(run = run.id, skill = %run.name, verdict, "an eval run ended");
        crate::telemetry::metrics::skill_verdict(&run.name, "eval", verdict);
    }
    Ok(())
}

/// Ends the first run of a draft that an improve run proved, with no trial
/// (ADR `a-kept-skill-improves`). The winner beat the kept text on more
/// cases than this run would score. Returns whether it ended.
#[cfg(feature = "skill-improve")]
fn end_proved(
    stores: &SqliteStores,
    run: &EvalRun,
    settings: &Settings,
    now: fn() -> i64,
) -> Result<bool> {
    let Some(draft) = run
        .draft
        .filter(|_| run.reason == littleguy_stores::skill_evals::DRAFTED)
    else {
        return Ok(false);
    };
    let Some((draft, _)) = stores.skill_draft_any(draft)? else {
        return Ok(false);
    };
    let Some(proof) = crate::prompt_evals::improve::proof(stores, &draft, settings)? else {
        return Ok(false);
    };
    let config = settings.evals;
    if !stores.start_eval_run(run.id, config.trials, config.margin())? {
        // A newer run of the draft took its place, and the next pass takes
        // that one.
        return Ok(true);
    }
    stores.set_eval_run_evidence(run.id, real_gate::Evidence::Real.label())?;
    let text = text_digest(&draft.description, &draft.body);
    stores.set_eval_run_model(run.id, &settings.model, &text)?;
    let note = format!("improve run {} measured it", proof.run);
    let ending = Ending {
        state: skill_gate::Verdict::Gain.label(),
        with_mean: proof.with_mean,
        without_mean: proof.without_mean,
        note: Some(&note),
    };
    finish(stores, run, ending, now())?;
    Ok(true)
}

/// The note of a run whose every case scored the same in each trial.
pub const NO_CASE_TELLS: &str = "no case shows a difference: each case scored the same in every \
     trial, with it and without it";

/// The note of a run that gained over every case, and lost on the cases
/// from real messages.
pub const LOST_REAL_WORK: &str = "on the cases from your past messages, the agent does worse with \
     it than without it";

/// The note of a run whose do-no-harm cases could not show harm.
pub const NO_CASE_SHOWS_HARM: &str = "no do-no-harm case could show harm: with the skill and \
     without it, the agent does not do what the request asks. Give a request that the agent \
     meets without the skill";

/// How the trials of a run ended.
struct Ended {
    verdict: skill_gate::Verdict,
    with_mean: Option<u32>,
    without_mean: Option<u32>,
    /// Which cases show a gain.
    evidence: Option<real_gate::Evidence>,
    /// Why there is no gain, or why complete trials measured nothing.
    note: Option<String>,
}

/// How the trials `done` of `run` ended over its `cases`. The author of
/// the skill wrote the first `written` of them, and the others come from
/// real messages. A merge that fell below one of its sources is no gain,
/// whatever its means say.
fn verdict_of(
    stores: &SqliteStores,
    run: &EvalRun,
    done: &[Trial],
    cases: &[EvalCase],
    written: usize,
    config: SkillEvalsConfig,
) -> Result<Ended> {
    let by_case = scores(done, cases.len());
    // An edit of the metaskill gains by the ratio of fixed to broken cases
    // (ADR `a-metaskill-writes-the-skill`). So does the metaskill over the
    // shelf in a comparison of the modes.
    if run.subject == METASKILL || run.subject == MODES {
        let judged = metaskill_gate::judge(&by_case, config.trials, config.margin());
        return Ok(Ended {
            verdict: judged.verdict,
            with_mean: judged.with_mean,
            without_mean: judged.without_mean,
            evidence: None,
            note: Some(judged.note()),
        });
    }
    let harms: Vec<bool> = cases.iter().map(|case| case.differs.is_some()).collect();
    let merge = merge_of_run(stores, run)?;
    let floors = merge
        .as_ref()
        .map(crate::skill_merge::floors)
        .unwrap_or_default();
    let judged =
        skill_gate::judge_with_floors(&by_case, &floors, &harms, config.trials, config.margin());
    let ended = |verdict, evidence, note| Ended {
        verdict,
        with_mean: judged.with_mean,
        without_mean: judged.without_mean,
        evidence,
        note,
    };
    let fell =
        merge.and_then(|merge| crate::skill_merge::regression(&by_case, &merge, config.margin()));
    if fell.is_some() {
        return Ok(ended(skill_gate::Verdict::NoGain, None, fell));
    }
    let real = by_case.get(written..).unwrap_or_default();
    let both = real_gate::judge(judged.verdict, real);
    let note = match (judged.verdict, both.verdict()) {
        // Every trial ran, so no case told the arms apart, or no harm could
        // show.
        (skill_gate::Verdict::Unmeasured, _) if judged.telling => Some(NO_CASE_SHOWS_HARM.into()),
        (skill_gate::Verdict::Unmeasured, _) => Some(NO_CASE_TELLS.into()),
        (skill_gate::Verdict::Gain, skill_gate::Verdict::NoGain) => Some(LOST_REAL_WORK.into()),
        _ => None,
    };
    Ok(ended(both.verdict(), both.evidence(), note))
}

/// The cases from real messages that `run` scores after its own, at most
/// `[skills.evals] session_cases`. The run keeps its first choice, so a run
/// that resumes scores the same cases.
fn session_evals(
    stores: &SqliteStores,
    run: &EvalRun,
    config: SkillEvalsConfig,
) -> Result<Vec<EvalCase>> {
    if let Some(chosen) = &run.session_evals {
        return Ok(serde_json::from_str(chosen).unwrap_or_default());
    }
    #[cfg(feature = "session-cases")]
    let chosen = {
        let most = usize::try_from(config.session_cases).unwrap_or(usize::MAX);
        crate::session_cases::chosen(session_cases_of(stores, run)?, most)
    };
    #[cfg(not(feature = "session-cases"))]
    let chosen: Vec<EvalCase> = {
        let _ = config;
        Vec::new()
    };
    stores.set_eval_run_session_evals(run.id, &serde_json::to_string(&chosen)?)?;
    Ok(chosen)
}

/// The session cases of what `run` measures: those of its draft, of the
/// kept skill that it revises, and of the kept skills that it merges.
#[cfg(feature = "session-cases")]
fn session_cases_of(
    stores: &SqliteStores,
    run: &EvalRun,
) -> Result<Vec<littleguy_stores::session_cases::SessionCase>> {
    use littleguy_stores::session_cases::CaseOf;
    let Some(name) = target_of(run) else {
        return Ok(Vec::new());
    };
    let merge = merge_of_run(stores, run)?;
    let mut owners = vec![CaseOf::Skill(name)];
    owners.extend(run.draft.map(CaseOf::Draft));
    for source in merge.iter().flat_map(crate::skill_merge::MergeOf::local) {
        if source != name {
            owners.push(CaseOf::Skill(source));
        }
    }
    let mut cases: Vec<littleguy_stores::session_cases::SessionCase> = Vec::new();
    for owner in owners {
        for found in stores.session_cases(owner)? {
            if !cases
                .iter()
                .any(|kept| kept.case.message == found.case.message)
            {
                cases.push(found);
            }
        }
    }
    Ok(cases)
}

/// Looks for cases of the draft of `run` in past messages, once per draft.
/// A look that fails only logs, and counts as done: a draft that waits for
/// the daily cap passes here at each poll.
#[cfg(feature = "session-cases")]
async fn look_for_draft(
    stores: &SqliteStores,
    run: &EvalRun,
    settings: &Settings,
    now: fn() -> i64,
) -> Result<()> {
    use littleguy_stores::session_cases::CaseOf;
    let Some(work) = settings.past_work() else {
        return Ok(());
    };
    let Some(draft) = run.draft else {
        return Ok(());
    };
    let of = CaseOf::Draft(draft);
    if stores.session_look(of)?.is_some() {
        return Ok(());
    }
    let Some((found, _)) = stores.skill_draft_any(draft)? else {
        return Ok(());
    };
    let record = serde_json::from_str(&found.record).ok();
    let subject = crate::session_cases::Subject {
        of,
        name: &found.name,
        description: &found.description,
        record: record.as_ref(),
    };
    if let Err(error) = crate::session_cases::look(stores, work, &subject, &[], now()).await {
        tracing::warn!(draft, error = %format!("{error:#}"), "a look for real cases failed");
        stores.note_session_look(of, now())?;
    }
    Ok(())
}

/// What the draft of `run` needs before its trials: a vet, and a look for
/// cases in past messages. A draft that an improve run proved needs no
/// trial. Returns the end of the pass, or `None` when the
/// trials go on.
///
/// # Errors
///
/// Returns an error when the store fails.
async fn ready_draft(
    stores: &SqliteStores,
    run: &EvalRun,
    settings: &Settings,
    now: fn() -> i64,
) -> Result<Option<Pass>> {
    let stop = vet_draft(stores, run, settings, now).await?;
    #[cfg(feature = "skill-improve")]
    if stop.is_none() && settings.evals.on && end_proved(stores, run, settings, now)? {
        return Ok(Some(Pass::Ended));
    }
    #[cfg(feature = "session-cases")]
    if stop.is_none() {
        look_for_draft(stores, run, settings, now).await?;
    }
    Ok(stop)
}

/// Vets the draft of `run` before its trials (ADR
/// `a-skill-is-vetted-for-its-use`). A vet of the same use and text is
/// kept, so a run that starts again makes no second call. A flag ends the
/// run as [`FLAGGED`] with no trial, and the draft waits for the owner.
/// Returns the end of the pass, or `None` when the trials go on.
///
/// # Errors
///
/// Returns an error when the store fails.
async fn vet_draft(
    stores: &SqliteStores,
    run: &EvalRun,
    settings: &Settings,
    now: fn() -> i64,
) -> Result<Option<Pass>> {
    use littleguy_stores::skill_vets::{FLAG, SKILL};
    let Some(draft) = run.draft.filter(|_| settings.vet.on) else {
        return Ok(None);
    };
    let Some((found, _)) = stores.skill_draft_any(draft)? else {
        return Ok(None);
    };
    let subject = crate::skill_vet::Subject::of_draft(&found);
    let (verdict, flags) =
        vet_kept_or_new(stores, settings, SKILL, &found.name, draft, &subject, now).await?;
    if verdict != FLAG {
        return Ok(None);
    }
    if !stores.start_eval_run(run.id, settings.evals.trials, settings.evals.margin())? {
        return Ok(Some(Pass::Superseded));
    }
    let note = format!("the vet flagged {}", flags.join(", "));
    let ending = Ending {
        state: FLAGGED,
        with_mean: None,
        without_mean: None,
        note: Some(&note),
    };
    finish(stores, run, ending, now())?;
    Ok(Some(Pass::Ended))
}

/// The work of a pass before its run: a re-run of the kept skills on a new
/// model, and the vet of what waits for it. Returns the oldest run that
/// waits.
///
/// # Errors
///
/// Returns an error when the store fails.
async fn next_run(
    stores: &SqliteStores,
    settings: &Settings,
    now: fn() -> i64,
) -> Result<Option<EvalRun>> {
    note_model(stores, &settings.model, now())?;
    vet_waiting(stores, settings, now).await?;
    #[cfg(feature = "session-cases")]
    if let (Some(work), Some(dir)) = (settings.past_work(), settings.skills_dir.as_deref()) {
        crate::session_cases::look_at_kept(stores, work, dir, now()).await?;
    }
    Ok(stores.next_eval_run()?)
}

/// The verdict and the flag labels of the draft `draft` of `subject_kind`
/// for `subject`: from a kept vet of the same digest, or from a new vet
/// that this call keeps.
///
/// # Errors
///
/// Returns an error when the store fails.
async fn vet_kept_or_new(
    stores: &SqliteStores,
    settings: &Settings,
    subject_kind: &str,
    name: &str,
    draft: i64,
    subject: &crate::skill_vet::Subject,
    now: fn() -> i64,
) -> Result<(String, Vec<String>)> {
    let digest = subject.digest();
    if let Some(vet) = stores
        .draft_vet(subject_kind, draft)?
        .filter(|vet| vet.digest == digest)
    {
        let flags = crate::skill_vet::flag_labels_of(&vet.ops);
        return Ok((vet.verdict, flags));
    }
    let vetted = vet_subject(settings, subject).await;
    let ops = serde_json::to_string(&vetted.ops)?;
    stores.add_vet(&NewVet {
        subject: subject_kind,
        name,
        draft: Some(draft),
        digest: &digest,
        verdict: vetted.verdict.label(),
        ops: &ops,
        note: vetted.note.as_deref(),
        prompt: crate::skill_vet::PROMPT,
        model: &vetted.model,
        usage: vetted.usage,
        at_ms: now(),
    })?;
    tracing::info!(
        subject = subject_kind,
        name,
        verdict = vetted.verdict.label(),
        "the vet judged a draft"
    );
    Ok((vetted.verdict.label().to_owned(), vetted.flag_labels()))
}

/// The vet of `subject` on the vet model of `settings`.
async fn vet_subject(
    settings: &Settings,
    subject: &crate::skill_vet::Subject,
) -> crate::skill_vet::Vetted {
    crate::skill_vet::vet(
        settings.vet.model.as_deref(),
        &subject.declared_use,
        &subject.text,
    )
    .await
}

/// Vets each script draft that waits with no vet of its text, and each
/// text that the owner or zerg added (ADR `a-skill-is-vetted-for-its-use`).
/// A script draft that flags waits for the owner. An added text is never
/// refused: its vet is only kept to show. With the vet off, nothing is
/// vetted, and the queue waits.
///
/// # Errors
///
/// Returns an error when the store fails.
async fn vet_waiting(stores: &SqliteStores, settings: &Settings, now: fn() -> i64) -> Result<()> {
    if !settings.vet.on {
        return Ok(());
    }
    #[cfg(feature = "scripts")]
    for draft in stores.script_drafts()? {
        let subject = crate::skill_vet::Subject::of_script_draft(&draft);
        let (verdict, _) = vet_kept_or_new(
            stores,
            settings,
            littleguy_stores::skill_vets::SCRIPT,
            &draft.name,
            draft.id,
            &subject,
            now,
        )
        .await?;
        // The council reads this verdict. A revision during the call
        // cleared it, and the text no longer matches, so nothing is
        // recorded and the next pass vets the new text.
        stores.set_script_vet(&draft, &verdict)?;
    }
    while let Some(queued) = stores.next_queued_vet()? {
        let subject = crate::skill_vet::Subject {
            declared_use: queued.declared_use,
            text: queued.text,
        };
        let vetted = vet_subject(settings, &subject).await;
        let ops = serde_json::to_string(&vetted.ops)?;
        stores.finish_queued_vet(
            queued.id,
            &NewVet {
                subject: &queued.subject,
                name: &queued.name,
                draft: None,
                digest: &subject.digest(),
                verdict: vetted.verdict.label(),
                ops: &ops,
                note: vetted.note.as_deref(),
                prompt: crate::skill_vet::PROMPT,
                model: &vetted.model,
                usage: vetted.usage,
                at_ms: now(),
            },
        )?;
        tracing::info!(subject = %queued.subject, name = %queued.name, verdict = vetted.verdict.label(), "the vet judged an added text");
    }
    Ok(())
}

/// The merge that the draft of `run` makes, if it makes one (ADR
/// `skills-consolidate-before-accept`).
fn merge_of_run(
    stores: &SqliteStores,
    run: &EvalRun,
) -> Result<Option<crate::skill_merge::MergeOf>> {
    let Some(draft) = run.draft else {
        return Ok(None);
    };
    let Some((found, _)) = stores.skill_draft_any(draft)? else {
        return Ok(None);
    };
    Ok(crate::skill_merge::of(&found))
}

/// The place of one trial in its run.
struct Slot<'a> {
    run: i64,
    case_no: u32,
    case: &'a EvalCase,
    arm: Arm,
    round: u32,
    /// The skill that the run measures, when it measures one.
    target: Option<&'a str>,
}

/// The name of the skill that `run` measures: a draft or a kept skill. The
/// other runs measure no single skill.
fn target_of(run: &EvalRun) -> Option<&str> {
    matches!(run.subject.as_str(), DRAFT | KEPT_SKILL).then_some(run.name.as_str())
}

/// Runs the trial of `slot` in the skills folder `skills`, and scores it.
/// `None` when it found a config of another basis and did not start.
async fn one_trial(
    trials: &dyn Trials,
    slot: &Slot<'_>,
    arms: &Arms,
    settings: &Settings,
    now: fn() -> i64,
) -> Option<(Trial, TrialResult)> {
    let skills = arms.dir(slot.arm);
    let config = settings.evals;
    let started_ms = now();
    let clock = Instant::now();
    let spec = TrialSpec {
        task: &slot.case.task,
        skills,
        message_id: format!(
            "eval-{}-{}-{}-{}",
            slot.run,
            slot.case_no,
            slot.arm.label(),
            slot.round
        ),
        timeout_secs: config.timeout_secs,
        max_steps: config.max_steps,
        config: &settings.config,
        overlay: None,
        trajectory: false,
        task_skill: arms.task_skill || (arms.compare && slot.arm == Arm::With),
        shelf: arms.compare && slot.arm == Arm::Without,
        mcp_meta: arms.meta(slot.arm),
        target: slot.target,
    };
    let result = trials.run(spec).await;
    if result.stale {
        return None;
    }
    let took = result.took.unwrap_or_else(|| clock.elapsed());
    let trial = Trial {
        case_no: slot.case_no,
        arm: slot.arm,
        score: slot.case.score(&result.answer, result.status == 0),
        status: result.status,
        rounds: result.rounds,
        tokens: result.tokens,
        ms: u64::try_from(took.as_millis()).unwrap_or(u64::MAX),
        started_ms,
        skill_load: result.skill_load,
    };
    Some((trial, result))
}

/// The two arms of the run `run` and its basis, or the note of an
/// unmeasured run when they do not build.
fn prepare(
    stores: &SqliteStores,
    run: &EvalRun,
    settings: &Settings,
    dir: &Path,
    now: fn() -> i64,
) -> Result<(Arms, String), &'static str> {
    let arms = if run.subject == METASKILL {
        metaskill_arms(stores, run, dir, now)?
    } else if run.subject == MODES {
        modes_arms(stores, run, dir)?
    } else if run.subject == LESSON {
        lesson_arms(run, dir)?
    } else {
        build_arms(stores, run, dir)?
    };
    match basis(settings, &[&arms.with, &arms.without]) {
        Ok(basis) => Ok((arms, basis)),
        Err(error) => {
            tracing::warn!(error = %format!("{error:#}"), run = run.id, "the skills folder of an eval run does not read");
            Err("its skills folder could not be read")
        }
    }
}

/// The two arms of the run `run`, or the note of an unmeasured run when
/// they do not build.
fn build_arms(stores: &SqliteStores, run: &EvalRun, dir: &Path) -> Result<Arms, &'static str> {
    match Arms::of(stores, run, dir) {
        Ok(Some(arms)) => Ok(arms),
        Ok(None) if run.draft.is_some() => Err("the draft is gone"),
        Ok(None) => Err("the skill is gone"),
        Err(error) => {
            tracing::warn!(error = %format!("{error:#}"), run = run.id, "the arms of an eval run do not build");
            Err("its skills folders could not be made")
        }
    }
}

/// The two arms of the run `run` of an edit of the metaskill, or the note
/// of an unmeasured run (ADR `a-metaskill-writes-the-skill`). The `with`
/// arm holds the edited metaskill, and the `without` arm the one in use.
/// An edit of another metaskill than the one in use is stale: the section
/// that it edits may have changed.
fn metaskill_arms(
    stores: &SqliteStores,
    run: &EvalRun,
    dir: &Path,
    now: fn() -> i64,
) -> Result<Arms, &'static str> {
    let edit = edit_of_run(&run.name)
        .map(|id| stores.metaskill_edit(id))
        .transpose()
        .map_err(|error| {
            tracing::warn!(%error, run = run.id, "the edit of an eval run does not read");
            "its edit could not be read"
        })?
        .flatten();
    let Some(edit) = edit.filter(|edit| edit.status == metaskill_edits::WAITING) else {
        return Err("the edit no longer waits");
    };
    let in_use = crate::metaskill::load(dir).map_err(|error| {
        tracing::warn!(error = %format!("{error:#}"), run = run.id, "the metaskill does not read");
        "the metaskill could not be read"
    })?;
    if in_use.digest != edit.base {
        if let Err(error) = stores.stale_metaskill_edits(&in_use.digest, now()) {
            tracing::warn!(%error, "the stale edits of the metaskill were not marked");
        }
        return Err("the metaskill changed since the edit");
    }
    let made = Arms::copies(dir).and_then(|mut arms| {
        let folder = arms.with.join(crate::metaskill::DIR);
        std::fs::create_dir_all(&folder)
            .with_context(|| format!("creating {}", folder.display()))?;
        let file = crate::metaskill::path(&arms.with);
        std::fs::write(&file, &edit.text).with_context(|| format!("writing {}", file.display()))?;
        arms.task_skill = true;
        arms.text = Some(crate::metaskill::load(&arms.with)?.digest);
        Ok(arms)
    });
    made.map_err(|error| {
        tracing::warn!(error = %format!("{error:#}"), run = run.id, "the arms of an edit do not build");
        "its skills folders could not be made"
    })
}

/// The two arms of the comparison `run` of the skill modes, or the note of
/// an unmeasured run (ADR `a-metaskill-writes-the-skill`). The `with` arm
/// drops each skill whose newest accepted draft named the scope
/// `procedure`, and writes a task skill for each op. The `without` arm is
/// the shelf as it is. A skill with no scope, such as one that the owner
/// added, stays in both.
fn modes_arms(stores: &SqliteStores, run: &EvalRun, dir: &Path) -> Result<Arms, &'static str> {
    use littleguy_stores::skill_drafts::PROCEDURE;
    let made = Arms::copies(dir).and_then(|mut arms| {
        for (name, scope) in stores.skill_scopes()? {
            if scope == PROCEDURE {
                crate::skills::retire(&arms.with, &name)?;
            }
        }
        arms.compare = true;
        arms.text = Some(crate::metaskill::load(&arms.with)?.digest);
        Ok(arms)
    });
    made.map_err(|error| {
        tracing::warn!(error = %format!("{error:#}"), run = run.id, "the arms of a comparison of the modes do not build");
        "its skills folders could not be made"
    })
}

/// The two arms of the lesson run `run`, or the note of an unmeasured run
/// (ADR `lessons-prove-their-gain`). Both arms are the folder as it is.
/// Each carries the `_meta` fields that zerg gave for it, checked again,
/// since the store holds them as text.
fn lesson_arms(run: &EvalRun, dir: &Path) -> Result<Arms, &'static str> {
    let Some(meta) = &run.trial_meta else {
        return Err("it has no meta fields for its arms");
    };
    let checked = |fields: &std::collections::BTreeMap<String, String>| {
        McpMeta::new(fields.clone()).map_err(|error| {
            tracing::warn!(%error, run = run.id, "a meta field of a lesson run is refused");
            "a meta field of its arms is refused"
        })
    };
    let with = checked(&meta.with)?;
    let without = checked(&meta.without)?;
    let made = Arms::copies(dir).map(|mut arms| {
        arms.meta = Some((with, without));
        arms
    });
    made.map_err(|error| {
        tracing::warn!(error = %format!("{error:#}"), run = run.id, "the arms of a lesson run do not build");
        "its skills folders could not be made"
    })
}

/// Why the run `run` stops before its next trial, if it does: the owner
/// turned the evals off, or the trials of the last day reached the cap.
/// The settings are read again here, so a change stops a pass mid-way.
fn stop_before_trial(
    stores: &SqliteStores,
    run: i64,
    settings: &Settings,
    fresh: &(dyn Fn() -> Settings + Sync),
    now_ms: i64,
) -> Result<Option<Pass>> {
    let now = fresh();
    if now.config != settings.config {
        // The next trial would read another config. The next pass pins the
        // run to its basis again, so it starts again with its trials kept.
        stores.pause_eval_run(run, CONFIG_CHANGED)?;
        return Ok(Some(Pass::Superseded));
    }
    let latest = now.evals;
    if !latest.on {
        // The next pass ends the run as off. Its trials stay.
        stores.pause_eval_run(run, EVALS_OFF)?;
        return Ok(Some(Pass::Superseded));
    }
    let day_ago = now_ms.saturating_sub(littleguy_core::tick_calls::DAY_MS);
    if stores.skill_trials_since(day_ago)? >= latest.daily_trials {
        stores.pause_eval_run(run, AT_THE_CAP)?;
        return Ok(Some(Pass::AtCap));
    }
    Ok(None)
}

/// Records the model `model` of the trials. When it changed since the last
/// pass, the evals of every kept skill run again.
fn note_model(stores: &SqliteStores, model: &str, now_ms: i64) -> Result<()> {
    let known = stores.skill_evals_meta(MODEL_KEY)?;
    if known.as_deref() == Some(model) {
        return Ok(());
    }
    if known.is_some() {
        // A run with trials of the old model starts again, so no verdict
        // mixes two models.
        let restarted = stores.restart_open_eval_runs(MODEL_CHANGED, now_ms)?;
        let queued = stores.queue_skill_reruns(None, MODEL_CHANGED, now_ms)?;
        tracing::info!(
            restarted,
            queued,
            model,
            "the model changed: the skill evals run again"
        );
    }
    stores.set_skill_evals_meta(MODEL_KEY, model)?;
    Ok(())
}

/// Records the routing fingerprint `fingerprint` of the context gate
/// (ADR `a-gate-picks-the-context`). When it changed since the last one
/// that the store keeps, the evals of every kept skill run again, since
/// the gate may now load another skill for the same task. The first
/// fingerprint queues nothing. Returns how many runs it queued.
///
/// # Errors
///
/// Returns an error when the store fails.
#[cfg(feature = "gate")]
pub fn note_routing(stores: &SqliteStores, fingerprint: &str, now_ms: i64) -> Result<u32> {
    let known = stores.skill_evals_meta(ROUTING_KEY)?;
    if known.as_deref() == Some(fingerprint) {
        return Ok(0);
    }
    let mut queued = 0;
    if known.is_some() {
        // A run with trials under the old routing starts again, so no
        // verdict mixes two routings.
        let restarted = stores.restart_open_eval_runs(ROUTING_CHANGED, now_ms)?;
        queued = stores.queue_skill_reruns(None, ROUTING_CHANGED, now_ms)?;
        tracing::info!(
            restarted,
            queued,
            fingerprint,
            "the routing changed: the skill evals run again"
        );
    }
    stores.set_skill_evals_meta(ROUTING_KEY, fingerprint)?;
    Ok(queued)
}

/// Why `trials` measured nothing, if they did not: a side where no trial
/// ended with an answer. Those trials could not start, sign in or finish,
/// and a tie of zeros must not pass as a gain.
fn silent_side(trials: &[Trial]) -> Option<&'static str> {
    let answered = |arm: Arm| {
        trials
            .iter()
            .any(|trial| trial.arm == arm && trial.status == 0)
    };
    if !answered(Arm::With) {
        Some("no trial with the skill ended with an answer")
    } else if !answered(Arm::Without) {
        Some("no trial without the skill ended with an answer")
    } else {
        None
    }
}

/// The scores of `trials`, by case.
fn scores(trials: &[Trial], cases: usize) -> Vec<CaseScores> {
    let mut by_case = vec![CaseScores::default(); cases];
    for trial in trials {
        let Some(case) = usize::try_from(trial.case_no)
            .ok()
            .and_then(|n| by_case.get_mut(n))
        else {
            continue;
        };
        match trial.arm {
            Arm::With => case.with.push(trial.score),
            Arm::Without => case.without.push(trial.score),
        }
    }
    by_case
}

/// The flag of `lg run` that sets the skills mode of the trial `spec`, if
/// it sets one.
const fn mode_flag(spec: &TrialSpec<'_>) -> Option<&'static str> {
    if spec.task_skill {
        Some("--task-skill")
    } else if spec.shelf {
        Some("--shelf")
    } else {
        None
    }
}

/// The two skills folders of a run, in a temp folder that goes with it.
struct Arms {
    root: PathBuf,
    with: PathBuf,
    without: PathBuf,
    /// Each trial writes a task skill from the metaskill of its arm.
    task_skill: bool,
    /// The arms compare the skill modes: `with` writes task skills, and
    /// `without` keeps the shelf.
    compare: bool,
    /// The digest of what the `with` arm measures, when it is not a skill:
    /// the edited metaskill.
    text: Option<String>,
    /// The `_meta` fields of the `with` and the `without` trials of a
    /// lesson run.
    meta: Option<(McpMeta, McpMeta)>,
}

impl Arms {
    /// Two copies of the skills folder `dir`.
    fn copies(dir: &Path) -> Result<Self> {
        let root = fresh_dir("lg-evals")?;
        let arms = Self {
            with: root.join("with"),
            without: root.join("without"),
            root,
            task_skill: false,
            compare: false,
            text: None,
            meta: None,
        };
        copy_dir(dir, &arms.with)?;
        copy_dir(dir, &arms.without)?;
        Ok(arms)
    }

    /// The arms of `run` from the skills folder `dir`, or `None` when the
    /// draft or the skill of the run is gone.
    fn of(stores: &SqliteStores, run: &EvalRun, dir: &Path) -> Result<Option<Self>> {
        let arms = Self::copies(dir)?;
        match run.draft {
            Some(draft) => {
                let Some((found, _)) = stores.skill_draft_any(draft)? else {
                    return Ok(None);
                };
                // A merge is measured against the folder that it would
                // leave: its sources go, and the merged skill comes.
                if let Some(merge) = crate::skill_merge::of(&found) {
                    for source in merge.local() {
                        crate::skills::retire(&arms.with, source)?;
                    }
                }
                crate::skills::write(
                    &arms.with,
                    &found.name,
                    &found.description,
                    &found.body,
                    "littleguy",
                )?;
            }
            None => {
                // A skill that the owner retired has nothing to measure.
                if !crate::skills::retire(&arms.without, &run.name)? {
                    return Ok(None);
                }
            }
        }
        Ok(Some(arms))
    }

    /// The digest of the text that the `with` arm measures: the skill
    /// `name`, or the edited metaskill.
    fn measured(&self, name: &str) -> String {
        self.text
            .clone()
            .unwrap_or_else(|| measured_text(&self.with, name))
    }

    /// The `_meta` fields of the trials of `arm`, if they carry any.
    fn meta(&self, arm: Arm) -> Option<&McpMeta> {
        self.meta.as_ref().map(|(with, without)| match arm {
            Arm::With => with,
            Arm::Without => without,
        })
    }

    fn dir(&self, arm: Arm) -> &Path {
        match arm {
            Arm::With => &self.with,
            Arm::Without => &self.without,
        }
    }
}

impl Drop for Arms {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// A new private folder `<prefix>-<pid>-<nanos>-<count>` under the temp
/// folder.
pub fn fresh_dir(prefix: &str) -> Result<PathBuf> {
    // Two passes in one process can read the same clock tick, as parallel
    // tests on a coarse clock do. The count keeps their folders apart.
    static MADE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    let made = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("{prefix}-{}-{nanos}-{made}", std::process::id()));
    crate::system::private_dir()
        .create(&dir)
        .with_context(|| format!("creating {}", dir.display()))?;
    Ok(dir)
}

/// Copies the folder `from` into the new folder `to`. A missing `from`
/// makes an empty `to`. Links are not followed.
pub fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to).with_context(|| format!("creating {}", to.display()))?;
    // A folder that is not there yet holds no skills. One that is there
    // and does not read is an error, never an empty arm.
    let entries = match std::fs::read_dir(from) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(error).with_context(|| format!("reading {}", from.display()));
        }
    };
    for entry in entries {
        let entry = entry?;
        let kind = entry.file_type()?;
        let target = to.join(entry.file_name());
        if kind.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), &target)
                .with_context(|| format!("copying {}", entry.path().display()))?;
        }
    }
    Ok(())
}

/// The process runner: each trial is `lg run --trial`.
#[derive(Debug, Clone)]
pub struct Process {
    launch: Launch,
}

impl Process {
    /// A runner that starts `launch`.
    #[must_use]
    pub const fn new(launch: Launch) -> Self {
        Self { launch }
    }

    async fn trial(&self, spec: TrialSpec<'_>) -> Result<TrialResult> {
        let clock = Instant::now();
        let place = Folder(fresh_dir("lg-trial")?);
        let db = place.0.join("lg.db");
        let keys = crate::house_keys::path_for(&self.launch.db);
        if keys.exists() {
            std::fs::copy(&keys, crate::house_keys::path_for(&db))
                .with_context(|| format!("copying {}", keys.display()))?;
        }
        let mut command = tokio::process::Command::new(&self.launch.exe);
        command.arg("run").args(&self.launch.args);
        if let Some(copy) = &self.launch.config {
            // A reload may write the shared copy at any time. The trial
            // reads a private copy, checked against its run, so it never
            // reads a config of another basis.
            let text =
                std::fs::read(copy).with_context(|| format!("reading {}", copy.display()))?;
            if digest([text.as_slice()]) != spec.config {
                return Ok(TrialResult {
                    status: -1,
                    stale: true,
                    ..TrialResult::default()
                });
            }
            let own = place.0.join("config.toml");
            std::fs::write(&own, &text).with_context(|| format!("writing {}", own.display()))?;
            command.arg("--config").arg(own);
        }
        let trajectory = place.0.join("trajectory.json");
        #[cfg(feature = "prompt-optimizer")]
        {
            if let Some(overlay) = spec.overlay {
                let file = place.0.join("overlay.json");
                std::fs::write(&file, overlay)
                    .with_context(|| format!("writing {}", file.display()))?;
                command.arg("--overlay").arg(file);
            }
            if spec.trajectory {
                command.arg("--trajectory").arg(&trajectory);
            }
        }
        // A build without the optimizer has no `--overlay` flag, so it
        // refuses an overlay trial rather than run the config profile.
        #[cfg(not(feature = "prompt-optimizer"))]
        if spec.overlay.is_some() {
            anyhow::bail!("this build has no prompt optimizer, so it cannot run an overlay trial");
        }
        command.args(mode_flag(&spec));
        // The `=` form keeps a field that starts with `-` one value.
        for pair in spec.mcp_meta.map(McpMeta::pairs).unwrap_or_default() {
            command.arg(format!("--mcp-meta={pair}"));
        }
        command
            .arg("--trial")
            .arg("--skills-dir")
            .arg(spec.skills)
            .arg("--db")
            .arg(&db)
            .arg("--timeout")
            .arg(spec.timeout_secs.to_string())
            .arg("--max-steps")
            .arg(spec.max_steps.to_string())
            .arg("--message-id")
            .arg(&spec.message_id)
            .arg("-")
            // The config is the file of `--config`. A config text would
            // win over it, and `LG_DB` is the database of the agent.
            .env_remove(crate::paths::CONFIG_TEXT_VAR)
            .env_remove("LG_DB")
            .current_dir(&place.0)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        let mut child = command.spawn().context("starting lg run")?;
        if let Some(mut stdin) = child.stdin.take() {
            use tokio::io::AsyncWriteExt as _;
            stdin.write_all(spec.task.as_bytes()).await?;
        }
        // `lg run` keeps its own cap. This one only stops a process that
        // hangs past it.
        let cap = Duration::from_secs(spec.timeout_secs.saturating_add(60));
        let output = match tokio::time::timeout(cap, child.wait_with_output()).await {
            Ok(output) => output.context("waiting for lg run")?,
            Err(_) => {
                return Ok(TrialResult {
                    status: -1,
                    ..TrialResult::default()
                });
            }
        };
        // The reads below are not part of the trial, so its time ends here.
        let took = clock.elapsed();
        Ok(ended(&spec, &output, took, db, &trajectory).await)
    }
}

/// The result of the trial of `spec` that ended with `output` after
/// `took`, with what its database `db` and its `trajectory` file hold.
async fn ended(
    spec: &TrialSpec<'_>,
    output: &std::process::Output,
    took: Duration,
    db: PathBuf,
    trajectory: &Path,
) -> TrialResult {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let (rounds, tokens) = spent(&stderr);
    // The calls that wrote task skills are not in the cost ledger, so
    // the trial counts them apart (ADR `a-metaskill-writes-the-skill`).
    let mut calls = usage(db.clone()).await;
    if spec.task_skill {
        calls.extend(task_skill_usage(&db));
    }
    // A trial that failed may have no whole op, so it makes no claim.
    let skill_load = match spec.target {
        Some(skill) if output.status.success() => {
            skill_load(db, skill.to_owned(), spec.message_id.clone()).await
        }
        _ => None,
    };
    TrialResult {
        answer: String::from_utf8_lossy(&output.stdout).into_owned(),
        status: output.status.code().unwrap_or(-1),
        rounds,
        tokens,
        usage: calls,
        stale: false,
        trajectory: if spec.trajectory {
            std::fs::read_to_string(trajectory).ok()
        } else {
            None
        },
        skill_load,
        took: Some(took),
    }
}

impl Trials for Process {
    fn run<'a>(&'a self, spec: TrialSpec<'a>) -> BoxFuture<'a, TrialResult> {
        Box::pin(async move {
            self.trial(spec).await.unwrap_or_else(|error| {
                tracing::warn!(error = %format!("{error:#}"), "an eval trial did not run");
                TrialResult {
                    status: -1,
                    ..TrialResult::default()
                }
            })
        })
    }
}

/// The temp folder of one trial. It goes at the end.
pub struct Folder(pub PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The tool rounds and the tokens on the last line of `lg run` that names
/// them: `lg run: <stop>, <n> rounds, <n> tokens, <t> s`.
fn spent(stderr: &str) -> (Option<u64>, Option<u64>) {
    let Some(line) = stderr
        .lines()
        .rev()
        .find(|line| line.starts_with("lg run: ") && line.contains(" rounds, "))
    else {
        return (None, None);
    };
    let number_before = |unit: &str| {
        line.split(", ")
            .find_map(|part| part.strip_suffix(unit))
            .and_then(|n| n.trim().parse().ok())
    };
    (number_before(" rounds"), number_before(" tokens"))
}

/// The calls that wrote the task skills of the trial database `db`.
fn task_skill_usage(db: &Path) -> Vec<TrialUsage> {
    let memory = crate::memory::path_for(db);
    if !memory.exists() {
        return Vec::new();
    }
    SqliteStores::open(&memory)
        .map_err(|error| anyhow::anyhow!("{error}"))
        .and_then(|stores| {
            stores
                .off_ledger_spend(&[littleguy_stores::off_ledger::TASK_SKILLS], 0)
                .map(|rows| rows.into_iter().map(|(_, row)| row).collect())
                .map_err(|error| anyhow::anyhow!("{error}"))
        })
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "the task skills of a trial do not read");
            Vec::new()
        })
}

/// Whether the op of the message `message_id` loaded `skill`, from the
/// history of the trial database `db`. `None` when the history does not
/// read: a diagnostic never fails a trial.
#[cfg(feature = "trajectory")]
async fn skill_load(db: PathBuf, skill: String, message_id: String) -> Option<LoadObservation> {
    let read = tokio::task::spawn_blocking(move || {
        // `lg run` sends the task under the key of its message id.
        let key = crate::client::message_key(Some(message_id))?;
        crate::atif::skill_load(&db, &skill, key)
    })
    .await;
    match read {
        Ok(Ok(seen)) => Some(seen),
        Ok(Err(error)) => {
            tracing::warn!(error = %format!("{error:#}"), "the skill loads of a trial do not read");
            None
        }
        Err(error) => {
            tracing::warn!(%error, "the read of the skill loads of a trial stopped");
            None
        }
    }
}

/// A build without the trajectory has no reader of the history.
#[cfg(not(feature = "trajectory"))]
#[expect(
    clippy::unused_async,
    reason = "the trajectory build awaits a blocking read, and the caller awaits both"
)]
async fn skill_load(_db: PathBuf, _skill: String, _message_id: String) -> Option<LoadObservation> {
    None
}

/// The model calls in the cost ledger of the trial database `db`.
#[cfg(feature = "self-debug")]
async fn usage(db: PathBuf) -> Vec<TrialUsage> {
    let read =
        tokio::task::spawn_blocking(move || littleguy_stores::runlog::RunLog::new(&db).usage(0))
            .await;
    let unsigned = |n: i64| u64::try_from(n).unwrap_or(0);
    match read {
        Ok(Ok(rows)) => rows
            .into_iter()
            .map(|row| TrialUsage {
                model: row.model,
                calls: unsigned(row.calls),
                input_tokens: unsigned(row.input_tokens),
                output_tokens: unsigned(row.output_tokens),
                cost_usd_micros: unsigned(row.cost_usd_micros),
                unpriced: unsigned(row.unpriced),
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// A build without the run log reads no ledger.
#[cfg(not(feature = "self-debug"))]
#[expect(
    clippy::unused_async,
    reason = "the run log build awaits a blocking read, and the caller awaits both"
)]
async fn usage(_db: PathBuf) -> Vec<TrialUsage> {
    Vec::new()
}

#[cfg(test)]
mod tests;
