//! Background jobs on a project Sprite (ADR `background-jobs`, amendment
//! "jobs on a project Sprite").
//!
//! The link of a command to a Sprite does not last for a long build. So zerg
//! starts the code apart from the link, and `lg` polls it. The code holds
//! its project Sprite awake with a task of that Sprite, and zerg ends a job
//! that nobody polls for ten minutes.
//!
//! A `cargo` command in `run_code` goes this way too, so a long build never
//! holds up the turn ([`run_code`]). The job outlives a restart of `lg`, and
//! [`resume`] follows it again.
//!
//! The registry of `crate::jobs` holds the job as it holds each other one:
//! the same ids, the same tools and the same wake at the end.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::Arc;
use std::time::Duration;

use autumn_harvest_agent::{AgentError, ToolContext};
use littleguy_core::refusal::{as_unsure, unsure};
use littleguy_core::{Project, call_key};
use littleguy_stores::kept_jobs::{CallKey, KeptJob, RunKey};
use serde_json::{Value, json};
use tokio::sync::oneshot;
use tokio::time::Instant;

use super::sprite::{
    RUNTIMES, WHERE, asked_secs, check_runtime, refuse_fields, run_key, zerg_failed,
};
use super::zerg::{JobSeen, RunCall, ZergError};
use super::{Projects, refuse};
use crate::jobs::{Ended, Entry, JobId, Jobs, StartJob, Waker, Work, now_ms, tail, told};

/// The default wall clock of a job, in seconds.
const DEFAULT_SECS: u64 = 3_600;

/// The longest wall clock of a job, in seconds. zerg has the same bound.
pub(super) const MAX_SECS: u64 = 4 * 3_600;

/// How long `run_code` waits for the end of a job that it started. A build
/// with nothing to do ends in this time, and needs no alert.
const DIRECT: Duration = Duration::from_secs(10);

/// How long the store keeps a job whose project left the config, in
/// milliseconds: a day.
const ORPHAN_MS: i64 = 24 * 60 * 60 * 1000;

/// The `cargo` commands that end in seconds, so they need no job.
const QUICK_CARGO: [&str; 18] = [
    "add",
    "clean",
    "fmt",
    "generate-lockfile",
    "help",
    "info",
    "init",
    "locate-project",
    "login",
    "metadata",
    "new",
    "owner",
    "pkgid",
    "read-manifest",
    "remove",
    "search",
    "tree",
    "version",
];

/// The words that may come before a command in a shell.
const PREFIXES: [&str; 15] = [
    "!", "command", "do", "elif", "else", "env", "exec", "if", "nice", "nohup", "then", "time",
    "timeout", "until", "while",
];

/// The options of `cargo` before its command that take a value.
const CARGO_VALUES: [&str; 3] = ["--color", "--config", "-C"];

/// Whether the shell code `code` runs a `cargo` command that may take
/// minutes: a build, a test, a lint or a command that this list does not
/// know. It reads words, not the shell grammar. A miss runs the code as each
/// other code, and a false match only makes it a job.
pub(super) fn runs_cargo(code: &str) -> bool {
    code.replace("\\\n", " ")
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .flat_map(|line| line.split([';', '&', '|', '(', ')', '{', '}', '`']))
        .any(slow_cargo)
}

/// Whether the shell command `command` is a `cargo` command that may take
/// minutes.
fn slow_cargo(command: &str) -> bool {
    // The open quote of an environment value such as `"-D warnings"`.
    let mut open: Option<char> = None;
    let mut words = command.split_whitespace().skip_while(|word| {
        let inside = open.is_some();
        let mut chars = word.chars();
        while let Some(c) = chars.next() {
            match open {
                // A backslash takes the next character with it, but not
                // between single quotes.
                None | Some('"') if c == '\\' => drop(chars.next()),
                Some(quote) if c == quote => open = None,
                None if matches!(c, '"' | '\'') => open = Some(c),
                _ => {}
            }
        }
        inside
            || PREFIXES.contains(word)
            || word.starts_with('-')
            || word.starts_with(|c: char| c.is_ascii_digit())
            || (word.contains('=') && !word.starts_with('='))
    });
    if words.next().and_then(|word| word.rsplit('/').next()) != Some("cargo") {
        return false;
    }
    while let Some(word) = words.next() {
        if CARGO_VALUES.contains(&word) {
            words.next();
        } else if !word.starts_with(['-', '+']) {
            return !QUICK_CARGO.contains(&word);
        }
    }
    // `cargo --version` and `cargo` alone.
    false
}

/// The jobs that `run_code` starts, and whether a wake tells this
/// conversation of their end.
#[derive(Debug, Clone)]
pub struct Background {
    /// The jobs of the daemon.
    pub jobs: Arc<Jobs>,
    /// Whether a wake tells this conversation that a job ended.
    pub alerts: bool,
    /// The bell of this conversation. `None` is the one of the main chat.
    pub waker: Option<Arc<dyn Waker>>,
}

/// What a job needs of the conversation that started it, after a restart.
#[derive(Debug, Default)]
pub struct Starter {
    /// The project where it has a project Sprite of its own.
    #[cfg(feature = "subthreads")]
    pub own: Option<String>,
    /// Its bell. `None` is the one of the main chat.
    pub waker: Option<Arc<dyn Waker>>,
}

/// Whether the `run_code` call `input` runs as a job: a `cargo` command that
/// may take minutes, or a run that asks for more than `most_secs`.
#[must_use]
pub fn takes(input: &Value, most_secs: u64) -> bool {
    let shell = matches!(input["runtime"].as_str(), Some("bash" | "sh"));
    let asked = asked_secs(input);
    asked.is_some_and(|secs| secs > most_secs)
        || (shell && input["code"].as_str().is_some_and(runs_cargo))
}

/// Runs the `run_code` call `input` as a job. A job that ends in a few
/// seconds answers with its end. Each other one answers with its id, and
/// its end wakes the assistant.
///
/// # Errors
///
/// Returns why the job is refused, or why zerg did not start it.
pub async fn run_code(
    background: &Background,
    projects: &Arc<Projects>,
    input: &Value,
    ctx: &ToolContext,
) -> Result<Value, AgentError> {
    run_code_at(background, projects, input, ctx, (PACE, DIRECT)).await
}

/// [`run_code`] with the times of `pace`, and a wait of `direct`.
pub(super) async fn run_code_at(
    background: &Background,
    projects: &Arc<Projects>,
    input: &Value,
    ctx: &ToolContext,
    (pace, direct): (Pace, Duration),
) -> Result<Value, AgentError> {
    refuse_fields(projects, input)?;
    let field = |name| super::text(input, name).map(str::to_owned);
    let job = StartJob {
        project: Some(field("project")?),
        runtime: field("runtime")?,
        code: field("code")?,
        args: Vec::new(),
        stdin: None,
        files: Vec::new(),
        env: BTreeMap::new(),
        workspace: None,
        timeout_secs: asked_secs(input),
    };
    let Background {
        jobs,
        alerts,
        waker,
    } = background;
    let id = start_at(jobs, projects, job, ctx, (pace, waker.clone())).await?;
    let view = tokio::select! {
        // The job started, so an id that is gone says nothing of its end.
        view = jobs.wait(id.as_str(), direct) => view.map_err(as_unsure)?,
        () = ctx.cancel.cancelled() => {
            jobs.cancel(id.as_str()).ok();
            return Err(unsure("the run was cancelled, so its job stops"));
        }
    };
    Ok(told(view, *alerts))
}

/// Follows each job that an older daemon left on a project Sprite.
/// `starter_of` names the conversation at a seat.
pub fn resume(
    jobs: &Arc<Jobs>,
    projects: Option<&Arc<Projects>>,
    starter_of: impl Fn(u64) -> Starter,
) {
    resume_at(jobs, projects, starter_of, PACE);
}

/// [`resume`] with the times of `pace`.
pub(super) fn resume_at(
    jobs: &Arc<Jobs>,
    projects: Option<&Arc<Projects>>,
    starter_of: impl Fn(u64) -> Starter,
    pace: Pace,
) {
    for kept in jobs.lost() {
        let starter = starter_of(kept.seat);
        let entry = Entry {
            runtime: kept.runtime.clone(),
            project: Some(kept.project.clone()),
            waker: starter.waker,
            thread: Some(kept.seat).filter(|seat| *seat != 0),
        };
        match jobs.replay_end(&kept, &entry) {
            Ok(true) => continue,
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(%error, job = %kept.id, "could not check for a saved result");
                continue;
            }
        }
        let Some(projects) = projects else { continue };
        let Ok(project) = projects.project(&kept.project).cloned() else {
            if now_ms().saturating_sub(kept.started_ms) > ORPHAN_MS {
                jobs.forget(&kept.id);
            }
            continue;
        };
        #[cfg(feature = "subthreads")]
        let projects = Arc::new(projects.at_seat(kept.seat, starter.own));
        #[cfg(not(feature = "subthreads"))]
        let projects = Arc::clone(projects);
        let remote = Remote {
            #[cfg(feature = "subthreads")]
            _work_tree: projects.hold_for_job(&project),
            seat: kept.seat,
            projects,
            project,
            key: kept.run.clone(),
            pace,
        };
        let followed = jobs.resume(&kept, entry, |work| async move {
            Some(remote.follow(&work).await)
        });
        match followed {
            Ok(id) => tracing::info!(job = %id, "a job goes on after a restart"),
            Err(error) => tracing::warn!(%error, job = %kept.id, "a job was not followed"),
        }
    }
}

/// The tries of a start. A key starts once, so a try after a lost answer
/// starts nothing twice.
const START_TRIES: u32 = 3;

/// The times of the calls to zerg.
#[derive(Debug, Clone, Copy)]
pub(super) struct Pace {
    /// The pause before the first poll. Each later one doubles, up to
    /// `most`.
    pub first: Duration,
    /// The longest pause between two polls.
    pub most: Duration,
    /// How long zerg may give no answer before `lg` gives the job up. zerg
    /// ends a job with no poll after the same time.
    pub give_up: Duration,
}

/// The times of a real job.
const PACE: Pace = Pace {
    first: Duration::from_secs(1),
    most: Duration::from_secs(10),
    give_up: Duration::from_mins(10),
};

/// Adds what `start_job` says and takes for a project Sprite to its
/// description `text` and its `schema`. With `sandbox`, a job may also run
/// in the sandbox.
#[must_use]
pub fn describe(
    projects: &Projects,
    sandbox: bool,
    mut text: String,
    mut schema: Value,
) -> (String, Value) {
    let names: Vec<&str> = projects
        .config
        .projects
        .iter()
        .filter(|project| project.sprite)
        .map(|project| project.name.as_str())
        .collect();
    if sandbox {
        text.push_str(" That holds without `project`. ");
    }
    let _ = write!(
        text,
        "With `project` ({}), the job runs in the work tree on the project Sprite of that \
         project, with `runtime` ({}), `code` and `timeout_secs` (1 to {MAX_SECS}, \
         {DEFAULT_SECS} by default). It starts with no approval wait. The project Sprite stays \
         awake until it ends, and job_status shows its output while it runs. Use it for each \
         build or test suite that may take more than four minutes. {WHERE}",
        names.join(", "),
        RUNTIMES.join(", "),
    );
    let properties = &mut schema["properties"];
    properties["project"] = json!({
        "type": "string",
        "enum": names,
        "description": "A project with a project Sprite: the job runs there.",
    });
    let mut runtimes: Vec<Value> = properties["runtime"]["enum"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    for runtime in RUNTIMES {
        if !runtimes.contains(&json!(runtime)) {
            runtimes.push(json!(runtime));
        }
    }
    properties["runtime"]["enum"] = Value::Array(runtimes);
    let most = properties["timeout_secs"]["maximum"]
        .as_u64()
        .unwrap_or(0)
        .max(MAX_SECS);
    properties["timeout_secs"] = json!({
        "type": "integer", "minimum": 1, "maximum": most,
        "description": "The wall clock of the job.",
    });
    if !sandbox {
        schema["required"] = json!(["project", "runtime", "code"]);
    }
    (text, schema)
}

/// Starts `job` on the project Sprite of its project. Returns its id once
/// zerg started it. `waker` hears of its end, or the main chat with `None`.
///
/// # Errors
///
/// Returns why the job is refused, or why zerg did not start it.
pub async fn start(
    jobs: &Arc<Jobs>,
    projects: &Arc<Projects>,
    job: StartJob,
    ctx: &ToolContext,
    waker: Option<Arc<dyn Waker>>,
) -> Result<JobId, AgentError> {
    start_at(jobs, projects, job, ctx, (PACE, waker)).await
}

/// [`start`] with the times of the pace.
pub(super) async fn start_at(
    jobs: &Arc<Jobs>,
    projects: &Arc<Projects>,
    job: StartJob,
    ctx: &ToolContext,
    (pace, waker): (Pace, Option<Arc<dyn Waker>>),
) -> Result<JobId, AgentError> {
    let project = projects
        .project(job.project.as_deref().unwrap_or_default())?
        .clone();
    projects.sprite_route(&project, ctx, true)?;
    refuse_fields(
        projects,
        &json!({"args": job.args, "stdin": job.stdin, "files": job.files, "env": job.env,
                "workspace": job.workspace}),
    )?;
    check_runtime(&job.runtime)?;
    if job.code.trim().is_empty() {
        return Err(refuse("`code` is empty"));
    }
    let timeout_secs = job.timeout_secs.unwrap_or(DEFAULT_SECS);
    if !(1..=MAX_SECS).contains(&timeout_secs) {
        return Err(refuse(format!(
            "`timeout_secs` is from 1 to {MAX_SECS} for a job on a project Sprite"
        )));
    }
    projects.zerg()?;
    #[cfg(feature = "subthreads")]
    let work_tree = projects.pin(&project).await;
    let remote = Remote {
        #[cfg(feature = "subthreads")]
        _work_tree: work_tree,
        seat: seat_of(projects),
        projects: Arc::clone(projects),
        project,
        key: RunKey::new(run_key(ctx)),
        pace,
    };
    let entry = remote.entry(&job.runtime, waker);
    let (registry, call) = (Arc::clone(jobs), CallKey::new(call_key(ctx)));
    let (told, started) = oneshot::channel();
    let id = jobs.enter(&call_key(ctx), entry, |work| async move {
        let begun = remote.begin(&job, timeout_secs).await;
        let failed = begun.is_err();
        told.send(begun).ok();
        if failed {
            return None;
        }
        registry.keep(&remote.kept(&work, &job.runtime, call));
        Some(remote.follow(&work).await)
    })?;
    tokio::select! {
        // A retried call finds the first job, and its sender is gone.
        begun = started => begun.unwrap_or(Ok(()))?,
        () = ctx.cancel.cancelled() => {
            // The model never hears the id, so nobody would stop the job.
            jobs.cancel(id.as_str()).ok();
            return Err(unsure("the call was cancelled, so the job stops"));
        }
    }
    Ok(id)
}

/// The seat of the conversation of `projects`.
#[cfg(feature = "subthreads")]
fn seat_of(projects: &Projects) -> u64 {
    projects.seat()
}

/// A build without side threads has the main chat only.
#[cfg(not(feature = "subthreads"))]
const fn seat_of(_projects: &Projects) -> u64 {
    0
}

/// A job on a project Sprite.
struct Remote {
    /// The seat of the conversation that started it.
    seat: u64,
    /// Keeps the other conversations out of the work tree until the job
    /// ends.
    #[cfg(feature = "subthreads")]
    _work_tree: Option<crate::subthreads::holds::JobHold>,
    projects: Arc<Projects>,
    project: Project,
    key: RunKey,
    pace: Pace,
}

/// Whether a later try can pass: zerg or the Sprite gave no answer.
const fn may_pass(error: &ZergError) -> bool {
    !matches!(error.status(), Some(status) if status < 500 && status != 429)
}

impl Remote {
    /// What the registry calls the job.
    fn entry(&self, runtime: &str, waker: Option<Arc<dyn Waker>>) -> Entry {
        Entry {
            runtime: runtime.to_owned(),
            project: Some(self.project.name.clone()),
            waker,
            thread: Some(self.seat).filter(|seat| *seat != 0),
        }
    }

    /// The row of the job for the next daemon.
    fn kept(&self, work: &Work, runtime: &str, call: CallKey) -> KeptJob {
        KeptJob {
            id: work.id.clone(),
            call,
            run: self.key.clone(),
            project: self.project.name.clone(),
            runtime: runtime.to_owned(),
            seat: self.seat,
            started_ms: now_ms(),
        }
    }

    /// Starts the code. A failure of the Sprite or of the link gets
    /// another try.
    async fn begin(&self, job: &StartJob, timeout_secs: u64) -> Result<(), AgentError> {
        let zerg = self.projects.zerg()?;
        let call = RunCall {
            key: self.key.as_str(),
            runtime: &job.runtime,
            code: &job.code,
            timeout_secs,
        };
        let mut tries = 1;
        loop {
            let error = match zerg.start(&self.project.name, &call).await {
                Ok(()) => return Ok(()),
                Err(error) => error,
            };
            if tries >= START_TRIES || !may_pass(&error) {
                // The last answer may be lost, so the code may run.
                if may_pass(&error) {
                    zerg.stop(&self.project.name, self.key.as_str()).await.ok();
                }
                let error = zerg_failed(&self.project, &error);
                // An earlier try may have started it.
                return Err(if tries > 1 { as_unsure(error) } else { error });
            }
            tries += 1;
            tokio::time::sleep(self.pace.first).await;
        }
    }

    /// Polls the job until it ends. A cancel stops it, and the polls then
    /// say how it ended.
    async fn follow(&self, work: &Work) -> Ended {
        let zerg = match self.projects.zerg() {
            Ok(zerg) => zerg,
            Err(error) => return failed(error.message()),
        };
        let name = &self.project.name;
        let mut pause = self.pace.first;
        let mut answered = Instant::now();
        let mut cancelled = false;
        let mut stopping = false;
        loop {
            tokio::select! {
                () = tokio::time::sleep(pause) => {}
                () = work.cancel.cancelled(), if !cancelled => cancelled = true,
            }
            // A stop that failed gets another try after the next pause.
            if cancelled && !stopping {
                stopping = zerg.stop(name, self.key.as_str()).await.is_ok();
            }
            pause = if cancelled {
                self.pace.first
            } else {
                (pause * 2).min(self.pace.most)
            };
            match zerg.poll(name, self.key.as_str()).await {
                Ok(seen) => {
                    answered = Instant::now();
                    if let Some(ended) = end_of(&seen) {
                        return ended;
                    }
                    work.live.send_replace(tail(&seen.tail).0);
                }
                Err(error) if may_pass(&error) && answered.elapsed() < self.pace.give_up => {
                    tracing::warn!(job = %work.id, project = %name, %error, "a poll of a job failed");
                }
                Err(error) => {
                    let mut ended = failed(zerg_failed(&self.project, &error).message());
                    ended.stdout.clone_from(&work.live.borrow());
                    ended.stdout_cut = true;
                    return ended;
                }
            }
        }
    }
}

/// The end of a job that `lg` lost, for the reason `why`.
fn failed(why: &str) -> Ended {
    Ended::without_output(format!("failed: {why}"), now_ms())
}

/// The end in the answer `seen` of a poll, or `None` while the job runs.
fn end_of(seen: &JobSeen) -> Option<Ended> {
    if seen.state != "ended" {
        return None;
    }
    let exit = seen.exit.unwrap_or(-1);
    let (outcome, exit_code) = match seen.why.as_deref() {
        Some("timeout") => (String::from("timed out"), None),
        Some("stopped") => (String::from("cancelled"), None),
        Some("unwatched") => (
            String::from("failed: zerg ended it, because lg did not look at it for ten minutes"),
            None,
        ),
        Some("lost") => (
            String::from(
                "failed: the project Sprite lost it. The Sprite restarted, or a restore took it",
            ),
            None,
        ),
        _ => (format!("exited {exit}"), Some(exit)),
    };
    let (stdout, cut) = tail(&seen.tail);
    Some(Ended {
        outcome,
        exit_code,
        stdout_cut: cut || seen.size > seen.tail.len() as u64,
        stdout,
        log: Some(format!("/home/sprite/.lg-runs/{}.log", seen.log)),
        at_ms: now_ms(),
        ..Ended::default()
    })
}
