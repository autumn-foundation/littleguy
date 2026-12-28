//! The runner of the mutant gate (ADR `a-test-proves-its-kills`).
//!
//! A task beside the daemon loop takes the oldest mutant run that waits,
//! under the daily cap of `[projects.mutants]`. For each run it:
//!
//! 1. builds two arms from the checkout: `new` at the head, and `old` with
//!    each changed test path as the fork point has it;
//! 2. lists the mutants of the changed code in `new`, and takes a fixed
//!    sample of `max_mutants`;
//! 3. runs the same mutants in each arm;
//! 4. pairs the outcomes by name, and records the verdict of
//!    `littleguy_core::mutant_gate`.
//!
//! The run calls no model. A run that the daemon stops mid-way runs again
//! from the start at the next start. A new head of the branch supersedes
//! the run, and the runner drops its result.
//!
//! [`CargoMutants`] runs `cargo mutants` on the `host` backend, in the arm
//! folder. The other backends of the engine cannot bind a folder
//! read-write yet, so the daemon starts no runner for them, and a push
//! queues no run.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::Result;
use autumn_harvest_agent::BoxFuture;
use littleguy_core::mutant_gate::Verdict;
use littleguy_core::mutant_plan::{self, ArmReport};
use littleguy_stores::SqliteStores;
use littleguy_stores::mutant_runs::{MutantEnding, MutantRun, RunState, Start};
use tokio::sync::{Notify, watch};

use crate::projects::Projects;
use crate::projects::gate::Arm;

/// How often the task looks for a run that waits, when no push rings it.
pub const POLL: Duration = Duration::from_secs(60);

/// The folder of the arms, under the folder of the checkouts.
pub const ARMS_DIR: &str = ".mutants";

/// One call of the mutant tool on one arm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArmCall {
    /// The tree of the arm. The tool runs in it.
    pub dir: PathBuf,
    /// A folder for the output of the tool, outside the tree.
    pub out: PathBuf,
    /// The build folder of the arm. Each arm has its own: cargo keys a
    /// path package by its place in the workspace, so a shared folder
    /// would run the test binary of the other arm.
    pub target: PathBuf,
    /// The source files to mutate.
    pub files: Vec<String>,
    /// The wall clock of the call.
    pub timeout: Duration,
}

/// The mutant tool of a toolchain.
pub trait MutantTool: Send + Sync {
    /// Downloads what the build of `call` needs, since the arms build
    /// offline. A failure is no end: the host may hold it all already.
    fn fetch<'a>(&'a self, _call: &'a ArmCall) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(std::future::ready(Ok(())))
    }

    /// The names of the mutants of `call.files`.
    fn list<'a>(&'a self, call: &'a ArmCall) -> BoxFuture<'a, Result<Vec<String>, String>>;

    /// Runs the mutants named `names`, and reads what the tests did. A
    /// report that the clock [`cut`](ArmReport::cut) holds the mutants that
    /// ran in time.
    fn run<'a>(
        &'a self,
        call: &'a ArmCall,
        names: &'a [String],
    ) -> BoxFuture<'a, Result<ArmReport, String>>;
}

/// What the runner needs. The daemon sends new settings at each reload.
#[derive(Clone)]
pub struct Settings {
    /// The project tools, with `[projects]` and its gate.
    pub projects: Arc<Projects>,
    /// The mutant tool.
    pub tool: Arc<dyn MutantTool>,
}

impl std::fmt::Debug for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Settings")
            .field("projects", &self.projects)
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
    /// Turns true once the first copy of the runtime file shipped.
    copied: OnceLock<watch::Receiver<bool>>,
}

impl Default for Link {
    fn default() -> Self {
        let (tx, rx) = watch::channel(None);
        Self {
            tx,
            rx: Some(rx),
            wake: Arc::new(Notify::new()),
            copied: OnceLock::new(),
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

    /// Holds the first run until `copied` is true. A first call wins. The
    /// daemon calls it before [`Self::start`].
    #[cfg(feature = "durability")]
    pub fn hold(&self, copied: watch::Receiver<bool>) {
        let _ = self.copied.set(copied);
    }

    /// Starts the runner once. A second call starts none.
    pub fn start(&mut self, stores: Arc<SqliteStores>) -> Option<tokio::task::JoinHandle<()>> {
        let rx = self.rx.take()?;
        Some(tokio::spawn(run_forever(
            stores,
            rx,
            Arc::clone(&self.wake),
            self.copied.get().cloned(),
        )))
    }
}

/// The longest wait for the first copy of the runtime file. A replica that
/// is down never gets the copy, and the gate must still run.
const COPY_WAIT: Duration = Duration::from_mins(30);

/// Waits until `copied` is true, its sender goes, or [`COPY_WAIT`] ends.
///
/// Each start of `lg serve` copies the whole runtime file to the replica. A
/// build at the same time fights for the same disk, and then each write of
/// the agent waits for minutes (ADR `mutants-wait-for-the-first-copy`).
async fn first_copy(copied: Option<watch::Receiver<bool>>) {
    let Some(mut copied) = copied else {
        return;
    };
    let waited = tokio::time::timeout(COPY_WAIT, copied.wait_for(|done| *done)).await;
    if waited.is_err() {
        tracing::warn!("the runtime file has no first copy yet; the mutant gate runs anyway");
    }
}

/// Runs the gate beside the loop for as long as the daemon runs. A pass
/// that fails only logs, and the next one tries again. The first run waits
/// for `copied`, the first copy of the runtime file.
pub async fn run_forever(
    stores: Arc<SqliteStores>,
    mut settings: watch::Receiver<Option<Settings>>,
    wake: Arc<Notify>,
    copied: Option<watch::Receiver<bool>>,
) {
    // A run that the last daemon left mid-way runs again.
    if let Err(error) = stores.requeue_running_mutant_runs() {
        tracing::warn!(%error, "the mutant runs that ran were not put back");
    }
    first_copy(copied).await;
    loop {
        let current = settings.borrow_and_update().clone();
        let outcome = match &current {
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

fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

/// One pass: the oldest run that waits, to its end.
///
/// # Errors
///
/// Returns an error when the store fails.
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
        Start::Gone => return Ok(Pass::Ended),
        Start::Started => {}
    }
    let root = settings
        .projects
        .dir
        .get()
        .join(ARMS_DIR)
        .join(run.id.to_string());
    // One run measures at a time. So the arms of a run that a crash
    // stopped can go, and a run that a restart put back starts clean.
    remove_arms(settings.projects.dir.get().join(ARMS_DIR)).await;
    let measured = measure(stores, settings, &run, &root).await;
    remove_arms(root).await;
    let ending = match measured {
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
    }
    if stores.finish_mutant_run(run.id, &ending, now_ms().max(now))? {
        Ok(Pass::Ended)
    } else {
        Ok(Pass::Superseded)
    }
}

/// Removes the arm folder `root`. The build folders of the arms hold
/// gigabytes in many files, so the blocking pool does it, and the daemon
/// keeps its worker threads.
async fn remove_arms(root: PathBuf) {
    let removed = tokio::task::spawn_blocking(move || match std::fs::remove_dir_all(&root) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            tracing::warn!(%error, dir = %root.display(), "the arms of a mutant run stay on the disk");
        }
        _ => {}
    })
    .await;
    if let Err(error) = removed {
        tracing::warn!(%error, "the removal of the arms did not end");
    }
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

/// The end of a run of `picked` mutants whose two baselines passed.
fn ending(old: &ArmReport, new: &ArmReport, picked: usize) -> Measured {
    let compared = mutant_plan::compare(old, new);
    let judged = compared.judgement;
    // A mutant that did not run could show the gain, so a cut run rejects
    // no branch for the lack of one. A lost kill still does. The counts and
    // the survivors stay, so the agent can act on them.
    let cut = (new.cut || old.cut) && judged.lost == 0 && judged.gained == 0;
    let (verdict, reason) = if cut {
        let reason = format!(
            "the time ran out after {} of {} mutants, and none of them shows a gain",
            judged.counted, picked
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

/// Builds the arms of `run` under `root`, runs both, and judges them.
async fn measure(
    stores: &SqliteStores,
    settings: &Settings,
    run: &MutantRun,
    root: &Path,
) -> Measured {
    let projects = &settings.projects;
    let Some(project) = projects.config.project(&run.project).cloned() else {
        return unmeasured(format!("{} is not a project any more", run.project));
    };
    if mutant_plan::examinable(&run.files).is_empty() {
        return unmeasured("the branch changes no source file that a mutant can reach");
    }
    let new = match projects.build_arm(&project, run, root, Arm::New).await {
        Ok(dir) => dir,
        Err(why) => return unmeasured(format!("the new arm was not built: {why}")),
    };
    let old = Arm::Old.dir(root);
    let timeout = Duration::from_secs(projects.config.mutants.timeout_secs);
    let call = |dir: PathBuf, name: &str| ArmCall {
        dir,
        out: root.join(format!("out-{name}")),
        target: root.join(format!("target-{name}")),
        files: run.files.clone(),
        timeout,
    };
    let new_call = call(new, "new");
    let old_call = call(old, "old");
    for dir in [&new_call.out, &old_call.out] {
        if let Err(error) = std::fs::create_dir_all(dir) {
            return unmeasured(format!("no output folder: {error}"));
        }
    }
    let names = match settings.tool.list(&new_call).await {
        Ok(names) => names,
        Err(why) => return unmeasured(why),
    };
    if let Err(why) = settings.tool.fetch(&new_call).await {
        let why = projects.redact_text(&why);
        tracing::warn!(run = run.id, %why, "the crates of a mutant run were not fetched");
    }
    let max = usize::try_from(projects.config.mutants.max_mutants).unwrap_or(usize::MAX);
    let names = mutant_plan::sample(&run.head, names, max);
    if names.is_empty() {
        return unmeasured("the mutant tool found no mutant in the changed code");
    }
    let new_report = match settings.tool.run(&new_call, &names).await {
        Ok(report) => report,
        Err(why) => return unmeasured(why),
    };
    if !still_runs(stores, run.id) {
        return Measured::Superseded;
    }
    if !new_report.baseline_ok {
        return unmeasured(
            "the tests of the branch fail with no mutant, or the branch does not build",
        );
    }
    // An empty list of names means every mutant to the tool, so the old arm
    // must not run with one.
    if new_report.cut && new_report.mutants.is_empty() {
        return unmeasured(format!(
            "the time ran out after 0 of {} mutants",
            names.len()
        ));
    }
    // The old arm is built only now. Code of the new arm that runs in its
    // run then finds no old arm to change.
    if let Err(why) = projects.build_arm(&project, run, root, Arm::Old).await {
        return unmeasured(format!("the old arm was not built: {why}"));
    }
    // A mutant that the new arm did not reach compares with nothing.
    let paired: Vec<String> = if new_report.cut {
        new_report.mutants.keys().cloned().collect()
    } else {
        names.clone()
    };
    let old_report = match settings.tool.run(&old_call, &paired).await {
        Ok(report) => report,
        Err(why) => return unmeasured(why),
    };
    if !still_runs(stores, run.id) {
        return Measured::Superseded;
    }
    if !old_report.baseline_ok {
        return unmeasured(
            "the tests of the base fail on the branch with no mutant, so the gate cannot compare \
             the two suites",
        );
    }
    ending(&old_report, &new_report, names.len())
}

/// `cargo mutants` on the `host` backend.
///
/// Each call runs in the arm folder as a process of the user of `lg`, with
/// the network of the host. It gets no secret variable of `lg`, and cargo
/// does not fetch. Each arm has its own build folder. A config file of the
/// daemon names the files and the mutants, so the tool does not read the
/// config of the repository. `--in-place` mutates the arm itself.
#[derive(Debug, Clone)]
pub struct CargoMutants {
    /// `[sandbox]`, for its toolchains and its environment.
    pub sandbox: littleguy_core::SandboxConfig,
    /// The names of the variables that hold secrets.
    pub secrets: Vec<String>,
}

/// The status of the script when the host has no `cargo mutants`.
const NO_TOOL: i32 = 90;

/// The script of a call: `$1` is the config file, `$2` the output folder,
/// `$3` `list`, `fetch` or `run`, and `$4` the seconds that a run may take.
///
/// `cargo mutants` starts each build in a process group of its own. So a
/// kill of the group of this script would leave the build running. The
/// script stops the tool with a SIGINT instead: the tool then ends its
/// build, and the outcomes so far are whole.
///
/// The build shares its host with the daemon. On Linux the kernel ends a
/// process of this script first when the memory runs out, not the daemon.
const SCRIPT: &str = r#"set -u
{ echo 1000 >/proc/self/oom_score_adj; } 2>/dev/null
if [ "$3" = fetch ]; then
  exec cargo fetch --locked >"$2/fetch.log" 2>&1
fi
cargo mutants --version >/dev/null 2>&1 || exit 90
if [ "$3" = list ]; then
  exec cargo mutants --list --json --config "$1" >"$2/list.json" 2>"$2/list.log"
fi
cargo mutants --in-place --no-shuffle --baseline run --config "$1" --output "$2" \
  >"$2/run.log" 2>&1 &
tool=$!
{ sleep "$4"; : >"$2/late"; kill -INT "$tool"; } >/dev/null 2>&1 &
wait "$tool"
code=$?
if [ -e "$2/late" ]; then exit 91; fi
exit "$code"
"#;

/// The compilers that an arm runs at once. Each one can hold gigabytes, and
/// cargo would start one per core of the Sprite.
const BUILD_JOBS: &str = "2";

/// The status of the script when the time of a run is over.
const LATE: i32 = 91;

/// The seconds that the tool may run inside the wall clock `timeout`. The
/// rest is for its end, before the backend kills the script.
fn soft_limit(timeout: Duration) -> u64 {
    let secs = timeout.as_secs();
    secs.saturating_sub((secs / 10).clamp(1, 60)).max(1)
}

/// The reason of an arm that ran out of time with nothing to compare.
fn too_late(timeout: Duration) -> String {
    format!(
        "the mutant tool ran past {} s in one arm",
        timeout.as_secs()
    )
}

/// Whether a run of `cargo mutants` that ended with `code` wrote its
/// outcome file. 0: all caught. 2: some missed. 3: some timed out. 4: the
/// baseline failed.
const fn wrote_outcomes(code: i32) -> bool {
    matches!(code, 0 | 2..=4)
}

/// The most bytes of a log that a reason reads, from its end.
const TAIL_BYTES: u64 = 64 << 10;

/// The most characters of a reason.
pub const MAX_REASON_CHARS: usize = 2_000;

/// `text`, cut to [`MAX_REASON_CHARS`] characters.
fn short_reason(text: &str) -> String {
    match text.char_indices().nth(MAX_REASON_CHARS) {
        Some((at, _)) => format!("{} [cut]", &text[..at]),
        None => text.to_owned(),
    }
}

/// The last lines of the file at `path`, for a reason. It reads at most
/// the last [`TAIL_BYTES`] of the file.
fn tail_of(path: &Path) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    let size = file.metadata().map_or(0, |meta| meta.len());
    if file
        .seek(SeekFrom::Start(size.saturating_sub(TAIL_BYTES)))
        .is_err()
    {
        return String::new();
    }
    let mut bytes = Vec::new();
    if file.take(TAIL_BYTES).read_to_end(&mut bytes).is_err() {
        return String::new();
    }
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text.lines().collect();
    short_reason(&lines[lines.len().saturating_sub(8)..].join("\n"))
}

/// The most bytes of an output file of the tool that the daemon reads.
const MAX_OUTPUT_BYTES: u64 = 16 << 20;

/// The text of the output file at `path`, when it is small enough.
fn read_output(path: &Path) -> Result<String, String> {
    let size = std::fs::metadata(path)
        .map_err(|e| format!("the mutant tool wrote no {}: {e}", path.display()))?
        .len();
    if size > MAX_OUTPUT_BYTES {
        return Err(format!(
            "the mutant tool wrote {size} bytes to {}, past the bound",
            path.display()
        ));
    }
    std::fs::read_to_string(path).map_err(|e| format!("{} does not read: {e}", path.display()))
}

impl CargoMutants {
    /// Runs the script in `call.dir` with the config text `config`.
    async fn script(&self, call: &ArmCall, config: &str, mode: &str) -> Result<i32, String> {
        use autumn_harvest::sandbox::{RunStatus, SandboxRequest};
        let file = call.out.join(format!("{mode}.toml"));
        std::fs::write(&file, config).map_err(|e| format!("no tool config: {e}"))?;
        let runtime = crate::sandbox::arm_runtime(
            &self.sandbox,
            &self.secrets,
            call.dir.clone(),
            call.timeout,
        )
        .map_err(|e| format!("the arm does not run: {e:#}"))?;
        let path_of = |path: &Path| path.to_string_lossy().into_owned();
        let request = SandboxRequest::new("bash", SCRIPT)
            .with_arg(path_of(&file))
            .with_arg(path_of(&call.out))
            .with_arg(mode)
            .with_arg(soft_limit(call.timeout).to_string())
            .with_env("CARGO_NET_OFFLINE", (mode != "fetch").to_string())
            .with_env("CARGO_TERM_COLOR", "never")
            // Nobody debugs an arm. Debug info only costs a Sprite memory
            // and disk.
            .with_env("CARGO_BUILD_JOBS", BUILD_JOBS)
            .with_env("CARGO_PROFILE_DEV_DEBUG", "0")
            .with_env("CARGO_PROFILE_TEST_DEBUG", "0")
            .with_env("CARGO_TARGET_DIR", path_of(&call.target));
        let cancel = tokio_util::sync::CancellationToken::new();
        let outcome = runtime
            .run(&request, &cancel)
            .await
            .map_err(|e| format!("the mutant tool did not run: {e}"))?;
        let code = match outcome.status {
            RunStatus::Exited { code } => code,
            RunStatus::TimedOut => return Err(too_late(call.timeout)),
            RunStatus::Signaled { signal } => {
                return Err(format!("the mutant tool ended on signal {signal}"));
            }
        };
        if code == NO_TOOL {
            return Err(String::from("the host has no cargo-mutants"));
        }
        Ok(code)
    }
}

impl MutantTool for CargoMutants {
    /// `cargo fetch` with the lockfile of the arm. It downloads, and builds
    /// nothing. A sandbox with no network gets none here.
    fn fetch<'a>(&'a self, call: &'a ArmCall) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            if !self.sandbox.network {
                return Ok(());
            }
            match self.script(call, "", "fetch").await? {
                0 => Ok(()),
                code => Err(format!(
                    "cargo fetch ended with {code}: {}",
                    tail_of(&call.out.join("fetch.log"))
                )),
            }
        })
    }

    fn list<'a>(&'a self, call: &'a ArmCall) -> BoxFuture<'a, Result<Vec<String>, String>> {
        Box::pin(async move {
            let config = mutant_plan::tool_config(&call.files, None);
            let code = self.script(call, &config, "list").await?;
            if code != 0 {
                return Err(format!(
                    "cargo mutants --list ended with {code}: {}",
                    tail_of(&call.out.join("list.log"))
                ));
            }
            let text = read_output(&call.out.join("list.json"))?;
            mutant_plan::parse_list(&text).map_err(|e| e.to_string())
        })
    }

    fn run<'a>(
        &'a self,
        call: &'a ArmCall,
        names: &'a [String],
    ) -> BoxFuture<'a, Result<ArmReport, String>> {
        Box::pin(async move {
            let config = mutant_plan::tool_config(&call.files, Some(names));
            let code = self.script(call, &config, "run").await?;
            if code == LATE {
                // The time can end before the tool writes an outcome.
                return read_output(&call.out.join("mutants.out/outcomes.json"))
                    .ok()
                    .and_then(|text| mutant_plan::parse_outcomes(&text).ok())
                    .filter(|report| report.baseline_ok)
                    .map(|report| ArmReport {
                        cut: true,
                        ..report
                    })
                    .ok_or_else(|| too_late(call.timeout));
            }
            if !wrote_outcomes(code) {
                return Err(format!(
                    "cargo mutants ended with {code}: {}",
                    tail_of(&call.out.join("run.log"))
                ));
            }
            let text = read_output(&call.out.join("mutants.out/outcomes.json"))?;
            mutant_plan::parse_gate_outcomes(&text).map_err(|e| e.to_string())
        })
    }
}

#[cfg(test)]
mod tests;
