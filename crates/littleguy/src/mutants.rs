//! The runner of the mutant gate (ADRs `a-test-proves-its-kills` and
//! `mutants-run-in-shards`).
//!
//! A task beside the daemon loop takes the oldest mutant run that waits,
//! under the daily cap of `[projects.mutants]`. For each run it:
//!
//! 1. prepares two arms on the project Sprite: `new` at the head, and `old`
//!    with each changed test path as the fork point has it;
//! 2. lists the mutants in `new`, and takes a fixed sample of `max_mutants` in
//!    the code that the tests of the branch are for;
//! 3. runs only those tests on the sample, in shards of [`SHARD`] mutants. A
//!    branch that only adds tests needs no `old` arm, and its run ends at the
//!    first kill (ADR `a-gate-for-the-tests-you-write`);
//! 4. pairs the outcomes by name, and records the verdict of
//!    `littleguy_core::mutant_gate`. Only a run with no gain wakes the
//!    agent, because only that one needs a new test. The runner writes each
//!    verdict into the open PR of the branch itself.
//!
//! No build runs on the Sprite of the agent, and no turn waits for a run. The
//! run calls no model. It saves its [`Progress`] after each step, so a
//! restart of the daemon goes on from the step that ran. A new head of the
//! branch supersedes the run, and the runner stops its step.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use autumn_harvest_agent::BoxFuture;
use littleguy_core::mutant_gate::{Outcome, Verdict};
use littleguy_core::mutant_plan::{self, ArmReport, ChangedLines};
use littleguy_core::mutant_tests::{Target, TestName, Written};
use littleguy_stores::SqliteStores;
use littleguy_stores::mutant_runs::{MutantBuild, MutantEnding, MutantRun, RunState, Start};
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, watch};

use crate::projects::Projects;
use crate::projects::gate::Arm;

/// How often the task looks for a run that waits, when no push rings it.
pub const POLL: Duration = Duration::from_secs(60);

/// The folder where an older `lg` built the arms, on the Sprite of the
/// agent. The runner removes what is left of it.
const OLD_ARMS_DIR: &str = ".mutants";

/// The version of `cargo-mutants` that a step installs when the project
/// Sprite has none. The setup script of zerg pins the same one.
pub const TOOL_VERSION: &str = "27.1.0";

/// The mutants of one shard.
pub const SHARD: usize = 8;

/// The failures of a step in a row that end a run.
const MAX_FAILURES: u32 = 3;

/// The steps in a row that zerg ended because nobody polled them, before a
/// run ends.
const MAX_UNWATCHED: u32 = 5;

/// The failures of the tests with no mutant that end a run. A second try
/// tells a flaky test from a broken one.
const MAX_BASELINE_FAILURES: u32 = 2;

/// The longest step, in seconds. zerg ends a job after four hours, and a
/// step may wait for the lock of its folder first.
const MAX_STEP_SECS: u64 = 12_000;

/// What a verdict says first when both arms built without default features.
const SMALL: &str = "Built without default features, because the whole build needs more memory \
                     than the project Sprite has. Code behind a default feature, such as \
                     database code, was not measured.";

/// The shortest step, in seconds, near the end of the time of a run.
const MIN_STEP_SECS: u64 = 600;

/// What the prepare step found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prepared {
    /// Each mutant of the changed code.
    pub names: Vec<String>,
    /// The lines that the branch changed.
    pub changed: ChangedLines,
    /// The tests that the branch writes.
    pub written: Written,
    /// What the run builds for those tests.
    pub target: Target,
    /// What the old arm builds. It does not have the files of the added tests.
    pub old_target: Target,
    /// The commit of the old arm.
    pub old: String,
}

/// One shard in one arm.
#[derive(Debug, Clone, Copy)]
pub struct ArmStep<'a> {
    /// The arm.
    pub arm: Arm,
    /// The commit whose tree the arm holds.
    pub tree: &'a str,
    /// The mutants of the shard.
    pub names: &'a [String],
    /// The tests to run.
    pub tests: &'a [TestName],
    /// What to build for those tests.
    pub target: &'a Target,
    /// Whether the step ends at the first kill, because it gives the verdict.
    pub until_kill: bool,
    /// How long the tool may run, in seconds.
    pub limit_secs: u64,
    /// Whether an earlier step took the memory of the Sprite, so this one
    /// runs one compiler and one test at a time.
    pub frugal: bool,
    /// Whether the arm builds without default features, because the whole
    /// build does not fit in the memory of the Sprite.
    pub small: bool,
}

/// Why a step gave no report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepError {
    /// The step failed. Another try may pass.
    Failed(String),
    /// The tests fail with no mutant, or the arm does not build.
    Baseline(String),
    /// The build took the memory of the project Sprite, or the Sprite
    /// restarted. A step with less at once may pass.
    Memory(String),
    /// zerg ended the step because `lg` did not poll it. The Sprite of the
    /// agent paused, which says nothing of the branch.
    Unwatched(String),
    /// The project Sprite holds no prepared folder any more.
    Unprepared,
    /// zerg does not answer for now. The run waits and goes on later.
    Away(String),
    /// zerg or git refuses the run for good.
    Refused(String),
    /// A new head superseded the run.
    Superseded,
}

/// Where the steps of a run happen. `key` names a step: a second call with
/// the key of a step that started finds that step. `alive` says whether the
/// run still counts.
pub trait Shards: Send + Sync + std::fmt::Debug {
    /// Builds both arms and lists the mutants.
    fn prepare<'a>(
        &'a self,
        run: &'a MutantRun,
        key: &'a str,
        alive: &'a (dyn Fn() -> bool + Sync),
    ) -> BoxFuture<'a, Result<Prepared, StepError>>;

    /// Runs one shard in one arm. A report that the clock
    /// [`cut`](ArmReport::cut) holds the mutants that ran in time.
    fn arm<'a>(
        &'a self,
        run: &'a MutantRun,
        key: &'a str,
        step: ArmStep<'a>,
        alive: &'a (dyn Fn() -> bool + Sync),
    ) -> BoxFuture<'a, Result<ArmReport, StepError>>;
}

/// Tells the agent that a run found no gain: the key of the news and its text.
pub type Alert = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// The steps of the runs.
pub type Steps = Arc<dyn Shards>;

/// What the runner needs. The daemon sends new settings at each reload.
#[derive(Clone)]
pub struct Settings {
    /// The project tools, with `[projects]` and its gate.
    pub projects: Arc<Projects>,
    /// Where the steps run.
    pub steps: Steps,
    /// Wakes the agent when a run found no gain. `None` in a config with no
    /// wakes: the agent then reads `project_status`.
    pub alert: Option<Alert>,
}

impl std::fmt::Debug for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Settings")
            .field("projects", &self.projects)
            .field("steps", &self.steps)
            .finish_non_exhaustive()
    }
}

/// What a pass did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pass {
    /// No run waits, or the gate is off.
    Idle,
    /// A run ended. Another may wait.
    Ended,
    /// A run waits for the daily cap.
    AtCap,
    /// A new head superseded the run mid-way.
    Superseded,
}

/// The bell of a mutant runner, which a queued run rings. A side thread
/// rings the runner of the main chat with it (ADR
/// `a-littleguy-has-side-threads`).
#[cfg(feature = "subthreads")]
#[derive(Debug, Clone)]
pub struct Bell(Arc<Notify>);

/// What the daemon shares with the mutant runner: the settings of the
/// config that runs now, and the bell that a queued run rings.
#[derive(Debug)]
pub struct Link {
    tx: watch::Sender<Option<Settings>>,
    rx: Option<watch::Receiver<Option<Settings>>>,
    wake: Arc<Notify>,
}

impl Default for Link {
    fn default() -> Self {
        let (tx, rx) = watch::channel(None);
        Self {
            tx,
            rx: Some(rx),
            wake: Arc::new(Notify::new()),
        }
    }
}

impl Link {
    /// The bell of this runner.
    #[cfg(feature = "subthreads")]
    #[must_use]
    pub fn bell(&self) -> Bell {
        Bell(Arc::clone(&self.wake))
    }

    /// A link that rings `bell` and starts no runner of its own. Its
    /// settings reach nobody: the runner has those of the main chat.
    #[cfg(feature = "subthreads")]
    #[must_use]
    pub fn beside(bell: Bell) -> Self {
        Self {
            rx: None,
            wake: bell.0,
            ..Self::default()
        }
    }

    /// The gate that the project tools take: it queues runs in `stores`
    /// and rings this runner.
    #[must_use]
    pub fn gate(&self, stores: Arc<SqliteStores>) -> crate::projects::gate::Gate {
        crate::projects::gate::Gate {
            stores,
            wake: Arc::clone(&self.wake),
        }
    }

    /// Sends the runner the settings of a new assembly. `None` stops new
    /// runs.
    pub fn update(&self, settings: Option<Settings>) {
        self.tx.send_replace(settings);
    }

    /// Starts the runner once. A second call starts none.
    pub fn start(&mut self, stores: Arc<SqliteStores>) -> Option<tokio::task::JoinHandle<()>> {
        let rx = self.rx.take()?;
        Some(tokio::spawn(run_forever(
            stores,
            rx,
            Arc::clone(&self.wake),
        )))
    }
}

/// Runs the gate beside the loop for as long as the daemon runs. A pass
/// that fails only logs, and the next one tries again.
pub async fn run_forever(
    stores: Arc<SqliteStores>,
    mut settings: watch::Receiver<Option<Settings>>,
    wake: Arc<Notify>,
) {
    // A run that the last daemon left mid-way goes on.
    if let Err(error) = stores.requeue_running_mutant_runs() {
        tracing::warn!(%error, "the mutant runs that ran were not put back");
    }
    let mut swept = false;
    loop {
        let current = settings.borrow_and_update().clone();
        if let Some(current) = current.as_ref().filter(|_| !swept) {
            swept = true;
            remove_old_arms(current.projects.dir.get().join(OLD_ARMS_DIR)).await;
        }
        let outcome = match &current {
            // zerg ends a step that nobody polls, so this Sprite stays awake.
            Some(current) => crate::sprite_task::while_busy(pass(&stores, current, now_ms())).await,
            None => Ok(Pass::Idle),
        };
        let wait = match outcome {
            Ok(Pass::Ended | Pass::Superseded) => continue,
            Ok(Pass::Idle | Pass::AtCap) => POLL,
            Err(error) => {
                tracing::warn!(error = %format!("{error:#}"), "a mutant pass failed");
                // A run that the pass left running waits again.
                if let Err(error) = stores.requeue_running_mutant_runs() {
                    tracing::warn!(%error, "the mutant runs that ran were not put back");
                }
                POLL
            }
        };
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            () = wake.notified() => {}
            changed = settings.changed() => {
                if changed.is_err() {
                    return;
                }
            }
        }
    }
}

/// Removes the folder `root` of an older `lg`. It can hold gigabytes in many
/// files, so the blocking pool does it.
async fn remove_old_arms(root: PathBuf) {
    let removed = tokio::task::spawn_blocking(move || match std::fs::remove_dir_all(&root) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            tracing::warn!(%error, dir = %root.display(), "the old mutant arms stay on the disk");
        }
        _ => {}
    })
    .await;
    if let Err(error) = removed {
        tracing::warn!(%error, "the removal of the old mutant arms did not end");
    }
}

fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

/// One pass: the oldest run that waits, to its end.
///
/// # Errors
///
/// Returns an error when the store fails, or zerg does not answer. The run
/// then waits, and a later pass goes on with it.
pub async fn pass(stores: &SqliteStores, settings: &Settings, now: i64) -> Result<Pass> {
    let gate = settings.projects.config.mutants;
    if !gate.on {
        return Ok(Pass::Idle);
    }
    let Some(run) = stores.next_mutant_run()? else {
        return Ok(Pass::Idle);
    };
    match stores.start_mutant_run(run.id, now, gate.daily_runs)? {
        Start::AtCap => return Ok(Pass::AtCap),
        Start::Gone => {
            // The store ends a run that stopped too often. Its PR hears so.
            settings.projects.tell_pr(run.id).await;
            return Ok(Pass::Ended);
        }
        Start::Started => {}
    }
    tracing::info!(run = run.id, project = %run.project, branch = %run.branch, "a mutant run starts");
    let ending = match measure(stores, settings, &run).await? {
        Measured::Ended(ending) => ending,
        Measured::Superseded => return Ok(Pass::Superseded),
    };
    // Redact first. The log, the store and the pull request get the same clean text.
    let ending = MutantEnding {
        reason: short_reason(&settings.projects.redact_text(&ending.reason)),
        survivors: ending
            .survivors
            .iter()
            .map(|name| settings.projects.redact_text(name))
            .collect(),
        ..ending
    };
    if ending.verdict == Verdict::Unmeasured.label() {
        tracing::warn!(run = run.id, reason = %ending.reason, "a mutant run is unmeasured");
    } else {
        tracing::info!(run = run.id, verdict = %ending.verdict, counted = ending.counted, "a mutant run ended");
    }
    if !stores.finish_mutant_run(run.id, &ending, now_ms().max(now))? {
        return Ok(Pass::Superseded);
    }
    settings.projects.tell_pr(run.id).await;
    // A gain and an unmeasured run ask nothing of the agent, so they cost no
    // turn of the model.
    if ending.verdict == Verdict::NoGain.label()
        && let Some(alert) = &settings.alert
    {
        alert(&format!("mutants:{}", run.id), &news(&run, &ending));
    }
    Ok(Pass::Ended)
}

/// What the agent hears of `run`, which found no gain. It holds no text of the repository: a
/// mutant name comes from the code of the branch, and `project_status` shows
/// it as outside text.
fn news(run: &MutantRun, ending: &MutantEnding) -> String {
    format!(
        "The mutant gate of {} in {} found no gain: {} mutants counted, {} kills gained, {} lost, \
         {} missed. Only the tests that the branch adds or edits ran, on the code that it changes \
         or that they name. An edited test lost a kill, or no new test caught a fault. Read the \
         survivors with project_status, write a test that catches one, and push the branch \
         again.",
        run.branch, run.project, ending.counted, ending.gained, ending.lost, ending.missed
    )
}

/// What a measure came to.
enum Measured {
    /// The run has an end to record.
    Ended(MutantEnding),
    /// A new head superseded the run.
    Superseded,
}

/// An end with no measure, for `reason`.
fn unmeasured(reason: impl Into<String>) -> Measured {
    Measured::Ended(MutantEnding {
        verdict: String::from(Verdict::Unmeasured.label()),
        reason: reason.into(),
        counted: 0,
        lost: 0,
        gained: 0,
        missed: 0,
        survivors: Vec::new(),
    })
}

/// Whether the run `id` still runs. A store that does not read gives
/// `true`, so the run goes on and its end is recorded.
fn still_runs(stores: &SqliteStores, id: i64) -> bool {
    match stores.mutant_run(id) {
        Ok(run) => run.is_some_and(|run| run.state == RunState::Running),
        Err(error) => {
            tracing::warn!(%error, "the mutant gate did not read its run");
            true
        }
    }
}

/// Where a run is. The store keeps it as JSON after each step.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
// A daemon that starts after an upgrade reads the progress of an older one.
#[serde(default)]
struct Progress {
    /// The number of the step that runs. It is in the key of the step, so
    /// a restart finds the job of the step.
    step: u64,
    /// When the step began, or `None` between two steps.
    began_ms: Option<i64>,
    /// Whether the project Sprite holds the arms.
    prepared: bool,
    /// The commit of the old arm.
    old: String,
    /// The tests that the branch writes. `None` in the progress of an older
    /// version, whose run starts again.
    written: Option<Written>,
    /// What the new arm builds.
    target: Target,
    /// What the old arm builds.
    old_target: Target,
    /// The mutants of the sample.
    picked: usize,
    /// The mutants with no outcome yet, in the order of the shards.
    left: Vec<String>,
    /// The outcomes of the new arm in the shard that the old arm runs now.
    pending: Option<ArmReport>,
    /// The outcomes of the new arm in the shards that ended.
    new: ArmReport,
    /// The outcomes of the old arm in the shards that ended.
    old_report: ArmReport,
    /// The failures in a row.
    failures: u32,
    /// The failures of the tests with no mutant, in a row.
    baseline_failures: u32,
    /// The steps in a row that zerg ended because nobody polled them.
    unwatched: u32,
    /// Whether a step took the memory of the Sprite. Each later step then
    /// runs one compiler and one test at a time.
    frugal: bool,
    /// Whether both arms build without default features.
    small: bool,
    /// The seconds of the steps, less the first one of each arm.
    spent_secs: u64,
}

impl Progress {
    /// The start of a new run that builds as `build`.
    fn starting(build: MutantBuild) -> Self {
        Self {
            frugal: build.frugal,
            small: build.small,
            ..Self::default()
        }
    }

    /// How the next step builds.
    const fn build(&self) -> MutantBuild {
        MutantBuild {
            frugal: self.frugal,
            small: self.small,
        }
    }

    /// Whether the branch adds a test. Only an added test must catch a fault.
    fn adds(&self) -> bool {
        self.written.as_ref().is_some_and(|w| !w.added.is_empty())
    }

    /// Whether the branch edits a test. Only the old version of that test can
    /// show a lost kill, so only then an old arm runs.
    fn edits(&self) -> bool {
        self.written.as_ref().is_some_and(|w| !w.edited.is_empty())
    }

    /// Whether the run has a kill that the old tests do not have.
    fn has_gain(&self) -> bool {
        self.new.mutants.iter().any(|(name, new)| {
            *new == Outcome::Caught && self.old_report.mutants.get(name) == Some(&Outcome::Missed)
        })
    }

    /// The tests of `arm`.
    fn tests(&self, arm: Arm) -> Vec<TestName> {
        let Some(written) = &self.written else {
            return Vec::new();
        };
        match arm {
            Arm::New => written
                .added
                .iter()
                .chain(&written.edited)
                .cloned()
                .collect(),
            Arm::Old => written.edited.clone(),
        }
    }

    /// The mutants of `new` that the old arm must run: the missed ones, which
    /// can show a lost kill, and the caught ones while an added test has no
    /// gain to show.
    fn for_old(&self, new: &ArmReport) -> Vec<String> {
        let wants_gain = self.adds() && !self.has_gain();
        new.mutants
            .iter()
            .filter(|(_, outcome)| match outcome {
                Outcome::Missed => true,
                Outcome::Caught => wants_gain,
                _ => false,
            })
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// What the status says of the run.
    fn note(&self) -> String {
        if self.picked == 0 {
            return String::from("prepares the project Sprite");
        }
        format!(
            "measured {} of {} mutants",
            self.picked.saturating_sub(self.left.len()),
            self.picked
        ) + if self.small {
            " without default features"
        } else {
            ""
        }
    }

    /// Whether the arm that runs next has no step behind it. That step
    /// builds everything, so it gets the whole time and counts for none.
    const fn is_first(&self) -> bool {
        if self.pending.is_none() {
            !self.new.baseline_ok
        } else {
            !self.old_report.baseline_ok
        }
    }

    /// Ends the step that began, at `now`.
    fn end_step(&mut self, first: bool, now: i64) {
        let took = self
            .began_ms
            .take()
            .map_or(0, |began| now.saturating_sub(began).max(0));
        if !first {
            self.spent_secs = self
                .spent_secs
                .saturating_add(u64::try_from(took / 1_000).unwrap_or(0));
        }
        self.step += 1;
    }

    /// Takes the report of the new arm on `shard`. `first` says that the step
    /// built the arm.
    fn take_new(&mut self, shard: &[String], report: ArmReport, first: bool) {
        let none_ran = report.mutants.is_empty();
        // A mutant that did not run in time stays for a later shard. When
        // none ran though the arm was built, one takes too long for any
        // shard.
        self.left.retain(|name| {
            if report.cut && (first || !none_ran) {
                !report.mutants.contains_key(name)
            } else {
                !shard.contains(name)
            }
        });
        self.new.baseline_ok = true;
        self.new.absent |= report.absent;
        if none_ran {
            return;
        }
        // The old tests do not have an added test, so they catch nothing with
        // it. That needs no run.
        if !self.edits() {
            self.old_report.baseline_ok = true;
            let missed = report.mutants.keys().map(|n| (n.clone(), Outcome::Missed));
            self.old_report.mutants.extend(missed);
            self.new.mutants.extend(report.mutants);
            return;
        }
        // The old arm must not run with no name: the tool reads that as
        // every mutant.
        if self.for_old(&report).is_empty() {
            self.new.mutants.extend(report.mutants);
        } else {
            self.pending = Some(report);
        }
    }

    /// Takes the report of the old arm on the shard that waits.
    fn take_old(&mut self, report: ArmReport) {
        if let Some(new) = self.pending.take() {
            self.new.mutants.extend(new.mutants);
        }
        self.old_report.baseline_ok = true;
        self.old_report.mutants.extend(report.mutants);
    }
}

/// The end of a run with the outcomes of `progress`. `stopped` says why the
/// run ended before its last shard.
fn ending(progress: &Progress, stopped: Option<&str>) -> Measured {
    let compare = if progress.small {
        mutant_plan::compare_part
    } else {
        mutant_plan::compare
    };
    let compared = compare(&progress.old_report, &progress.new);
    let judged = compared.judgement;
    // A mutant that did not run could show the gain, so a cut run rejects
    // no branch for the lack of one. A lost kill still does. The counts and
    // the survivors stay, so the agent can act on them.
    // The old arm ran each mutant of the new one that it had to, unless the
    // clock cut it.
    let ran = progress
        .new
        .mutants
        .iter()
        .filter(|(name, new)| {
            **new != Outcome::Missed || progress.old_report.mutants.contains_key(*name)
        })
        .count();
    let cut = ran < progress.picked && judged.lost == 0 && judged.gained == 0;
    let (verdict, reason) = if cut {
        let why = stopped.unwrap_or("the time ran out");
        let reason = format!(
            "{ran} of {} mutants ran, and none of them shows a gain: {why}",
            progress.picked
        );
        (Verdict::Unmeasured, reason)
    } else if progress.small && judged.verdict == Verdict::Unmeasured {
        let reason = format!("{ran} mutants ran, and none of them shows a gain that counts");
        (Verdict::Unmeasured, reason)
    } else if progress.new.absent && judged.lost == 0 && judged.gained == 0 {
        // The test that did not run could show the gain.
        let reason = format!(
            "{ran} mutants ran, and none of them shows a gain. Some tests that the branch adds \
             or edits are not in this build, probably behind a feature that it leaves out"
        );
        (Verdict::Unmeasured, reason)
    } else if !progress.adds() && judged.lost == 0 && judged.gained == 0 {
        // An edit of a test, such as a new fixture field, must lose no kill.
        // It does not have to catch more than before.
        let caught = progress.new.mutants.values();
        let caught = caught.filter(|new| **new == Outcome::Caught).count();
        let reason = format!(
            "the branch adds no test, and the tests that it edits lost no kill: they catch \
             {caught} of {ran} mutants"
        );
        (Verdict::Unmeasured, reason)
    } else {
        (judged.verdict, String::new())
    };
    Measured::Ended(MutantEnding {
        verdict: String::from(verdict.label()),
        reason,
        counted: judged.counted,
        lost: judged.lost,
        gained: judged.gained,
        missed: compared.missed,
        survivors: compared.survivors,
    })
}

/// The time of the steps of a run.
#[derive(Debug, Clone, Copy)]
struct Clock {
    /// The longest first step of an arm.
    arm_secs: u64,
}

impl Clock {
    /// What both arms may take after their first steps.
    const fn budget(self) -> u64 {
        self.arm_secs.saturating_mul(2)
    }

    /// The limit of the next step.
    fn limit(self, first: bool, spent: u64) -> u64 {
        let limit = if first {
            self.arm_secs
        } else {
            self.arm_secs
                .min(self.budget().saturating_sub(spent).max(MIN_STEP_SECS))
        };
        limit.min(MAX_STEP_SECS)
    }
}

/// What the next step is.
enum Next {
    Prepare,
    New(Vec<String>),
    Old(Vec<String>),
    Done,
}

/// The step that follows `progress`.
fn next_step(progress: &Progress, clock: Clock) -> Next {
    if !progress.prepared {
        return Next::Prepare;
    }
    if let Some(pending) = &progress.pending {
        return Next::Old(progress.for_old(pending));
    }
    // With no edited test, no kill can be lost, so a gain is the verdict.
    if !progress.edits() && progress.has_gain() {
        return Next::Done;
    }
    if progress.left.is_empty() || progress.spent_secs >= clock.budget() {
        return Next::Done;
    }
    Next::New(progress.left.iter().take(SHARD).cloned().collect())
}

/// What one step did.
enum Did {
    Prepared(Prepared),
    New(Vec<String>, ArmReport),
    Old(ArmReport),
}

/// Why `run` cannot be measured at all, when it cannot.
fn unfit(settings: &Settings, run: &MutantRun) -> Option<String> {
    let Some(project) = settings.projects.config.project(&run.project) else {
        return Some(format!("{} is not a project any more", run.project));
    };
    if !project.sprite {
        return Some(String::from("the project has no Sprite of its own"));
    }
    mutant_plan::examinable(&run.files)
        .is_empty()
        .then(|| String::from("the branch changes no source file that a mutant can reach"))
}

/// The step that goes on now.
#[derive(Debug, Clone, Copy)]
struct Begun {
    /// Whether it builds its arm.
    first: bool,
    /// How long its tool may run, in seconds.
    limit_secs: u64,
}

impl Progress {
    /// Takes what a step `did`. `Some` is the end of the run. A prepare of
    /// the head `head` picks `max` mutants at most.
    fn take(&mut self, did: Did, begun: Begun, head: &str, max: usize) -> Option<Measured> {
        self.end_step(begun.first, now_ms());
        self.failures = 0;
        self.unwatched = 0;
        match did {
            Did::Prepared(found) => {
                self.prepared = true;
                self.old = found.old;
                // A second prepare keeps the shards that ended.
                if self.picked == 0 {
                    self.left = mutant_plan::sample(
                        head,
                        found.names,
                        &found.changed,
                        &found.written.words,
                        max,
                    );
                    self.picked = self.left.len();
                }
                self.written = Some(found.written);
                self.target = found.target;
                self.old_target = found.old_target;
                return (self.picked == 0).then(|| {
                    unmeasured(
                        "the mutant tool found no mutant in the code that the branch changes or \
                         that its tests name",
                    )
                });
            }
            Did::New(_, report) | Did::Old(report) if begun.first && !report.baseline_ok => {
                return Some(unmeasured(format!(
                    "the build and the tests with no mutant ran past {} s",
                    begun.limit_secs
                )));
            }
            Did::New(shard, report) => self.take_new(&shard, report, begun.first),
            Did::Old(report) => self.take_old(report),
        }
        self.baseline_failures = 0;
        None
    }

    /// Takes the failure of a step that may run again. `Err` is the end of
    /// the run, and `Ok` says what failed.
    fn fail(&mut self, error: StepError, begun: Begun) -> Result<String, Measured> {
        self.end_step(begun.first, now_ms());
        // Neither one says anything of the branch, so neither one counts as a
        // failure. Both are bounded, so a run always ends.
        let error = match error {
            StepError::Memory(why) if !self.frugal => {
                self.frugal = true;
                return Ok(why);
            }
            // Only before an arm is built, so no run mixes two builds.
            StepError::Memory(why) if !self.small && !self.new.baseline_ok => {
                self.small = true;
                return Ok(why);
            }
            StepError::Unwatched(why) if self.unwatched < MAX_UNWATCHED => {
                self.unwatched += 1;
                return Ok(why);
            }
            error => error,
        };
        self.failures += 1;
        let why = match error {
            StepError::Baseline(tail) => {
                self.baseline_failures += 1;
                let whose = if self.pending.is_none() {
                    "the tests of the branch fail with no mutant, or the branch does not build"
                } else {
                    "the tests of the base fail on the branch with no mutant, so the gate cannot \
                     compare the two suites"
                };
                let why = format!("{whose}: {tail}");
                if self.baseline_failures >= MAX_BASELINE_FAILURES {
                    return Err(unmeasured(why));
                }
                why
            }
            StepError::Unprepared => {
                self.prepared = false;
                String::from("the project Sprite lost the mutant folder")
            }
            StepError::Memory(why) if !begun.first => format!(
                "the machine of the project ran out of memory, though this build fitted before. \
                 Another build probably ran beside it: {why}"
            ),
            StepError::Memory(why) => format!(
                "the build needs more memory than the project Sprite has, even with one compiler: \
                 {why}"
            ),
            StepError::Failed(why) | StepError::Away(why) => why,
            StepError::Unwatched(why) | StepError::Refused(why) => return Err(stopped(self, &why)),
            StepError::Superseded => return Err(Measured::Superseded),
        };
        if self.failures >= MAX_FAILURES {
            return Err(stopped(self, &why));
        }
        Ok(why)
    }
}

/// Runs the steps of `run` from its saved progress, and judges it. A run of
/// the small build says so first, since a long reason is cut at its end.
async fn measure(stores: &SqliteStores, settings: &Settings, run: &MutantRun) -> Result<Measured> {
    let mut progress = saved(stores, run)?;
    let measured = walk(stores, settings, run, &mut progress).await?;
    Ok(match measured {
        Measured::Ended(mut ending) if progress.small => {
            let gap = if ending.reason.is_empty() { "" } else { " " };
            ending.reason = format!("{SMALL}{gap}{}", ending.reason);
            Measured::Ended(ending)
        }
        Measured::Superseded => {
            tracing::info!(
                run = run.id,
                progress = %progress.note(),
                "a new commit superseded a mutant run"
            );
            Measured::Superseded
        }
        measured @ Measured::Ended(_) => measured,
    })
}

/// Runs the steps of `run` from `progress` to its end.
async fn walk(
    stores: &SqliteStores,
    settings: &Settings,
    run: &MutantRun,
    progress: &mut Progress,
) -> Result<Measured> {
    if let Some(why) = unfit(settings, run) {
        return Ok(unmeasured(why));
    }
    let config = &settings.projects.config.mutants;
    let clock = Clock {
        arm_secs: config.timeout_secs,
    };
    let max = usize::try_from(config.max_mutants).unwrap_or(usize::MAX);
    let alive = || still_runs(stores, run.id);
    let save = |progress: &Progress, advanced: bool| -> Result<bool> {
        let text = serde_json::to_string(progress)?;
        Ok(stores.save_mutant_progress(run.id, &text, &progress.note(), advanced)?)
    };
    loop {
        let next = next_step(progress, clock);
        if matches!(next, Next::Done) {
            return Ok(ending(progress, None));
        }
        // A prepare builds new commits, so each try is a step of its own.
        if matches!(next, Next::Prepare) && progress.began_ms.is_some() {
            progress.end_step(true, now_ms());
        }
        progress.began_ms.get_or_insert_with(now_ms);
        if !save(progress, false)? {
            return Ok(Measured::Superseded);
        }
        let first = matches!(next, Next::Prepare) || progress.is_first();
        let begun = Begun {
            first,
            limit_secs: clock.limit(first, progress.spent_secs),
        };
        let key = step_key(run, progress.step);
        let did = take_step(
            settings,
            run,
            progress,
            next,
            &key,
            begun.limit_secs,
            &alive,
        )
        .await;
        let advanced = did.is_ok();
        match did {
            Ok(did) => {
                if let Some(end) = progress.take(did, begun, &run.head, max) {
                    return Ok(end);
                }
                tracing::info!(run = run.id, progress = %progress.note(), "a mutant step ended");
            }
            // The step may still run. The next pass finds it by its key.
            Err(StepError::Away(why)) => {
                anyhow::bail!("{}", settings.projects.redact_text(&why));
            }
            Err(error) => {
                let build = progress.build();
                let failed = progress.fail(error, begun);
                // Each push starts a new run. It must not take the memory of
                // the machine again to learn the same.
                if progress.build() != build {
                    stores.keep_mutant_build(&run.project, progress.build(), now_ms())?;
                }
                match failed {
                    Ok(why) => {
                        let why = settings.projects.redact_text(&why);
                        tracing::warn!(run = run.id, %why, "a mutant step failed");
                    }
                    Err(end) => return Ok(end),
                }
            }
        }
        if !save(progress, advanced)? {
            return Ok(Measured::Superseded);
        }
    }
}

/// The end of a run that cannot go on, for `why`. The shards that ended
/// still count.
fn stopped(progress: &Progress, why: &str) -> Measured {
    if progress.new.mutants.is_empty() {
        unmeasured(why)
    } else {
        ending(progress, Some(why))
    }
}

/// The saved progress of `run`. Text that does not read starts again. A run
/// with no progress starts with the build that fitted in an earlier run.
fn saved(stores: &SqliteStores, run: &MutantRun) -> Result<Progress> {
    let Some(text) = stores.mutant_progress(run.id)? else {
        let build = stores.mutant_build(&run.project, now_ms())?;
        return Ok(Progress::starting(build));
    };
    let progress: Progress = serde_json::from_str(&text).unwrap_or_else(|error| {
        tracing::warn!(%error, run = run.id, "the progress of a mutant run does not read");
        Progress::default()
    });
    // An older version measured another sample with all the tests.
    if progress.prepared && progress.written.is_none() {
        return Ok(Progress {
            step: progress.step + 1,
            ..Progress::starting(progress.build())
        });
    }
    Ok(progress)
}

/// The key of the step `step` of `run`. It holds the head, so a run of an
/// older copy of the store never finds the step of another branch.
fn step_key(run: &MutantRun, step: u64) -> String {
    let head = run.head.get(..12).unwrap_or(&run.head);
    format!("mutants:{}:{}:{head}:{step}", run.id, run.queued_ms)
}

/// Does the step `next`.
async fn take_step(
    settings: &Settings,
    run: &MutantRun,
    progress: &Progress,
    next: Next,
    key: &str,
    limit_secs: u64,
    alive: &(dyn Fn() -> bool + Sync),
) -> Result<Did, StepError> {
    let (arm, tree, names) = match next {
        Next::New(names) => (Arm::New, &run.head, names),
        Next::Old(names) => (Arm::Old, &progress.old, names),
        Next::Prepare | Next::Done => {
            return settings
                .steps
                .prepare(run, key, alive)
                .await
                .map(Did::Prepared);
        }
    };
    let step = ArmStep {
        arm,
        tree,
        names: &names,
        tests: &progress.tests(arm),
        target: match arm {
            Arm::New => &progress.target,
            Arm::Old => &progress.old_target,
        },
        until_kill: arm == Arm::New && !progress.edits(),
        limit_secs,
        frugal: progress.frugal,
        small: progress.small,
    };
    let report = settings.steps.arm(run, key, step, alive).await?;
    Ok(match arm {
        Arm::New => Did::New(names, report),
        Arm::Old => Did::Old(report),
    })
}

/// The most characters of a reason.
pub const MAX_REASON_CHARS: usize = 2_000;

/// `text`, cut to [`MAX_REASON_CHARS`] characters.
fn short_reason(text: &str) -> String {
    match text.char_indices().nth(MAX_REASON_CHARS) {
        Some((at, _)) => format!("{} [cut]", &text[..at]),
        None => text.to_owned(),
    }
}

#[cfg(test)]
mod tests;
