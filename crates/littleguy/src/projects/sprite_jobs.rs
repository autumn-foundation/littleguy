//! Background jobs on a project Sprite (ADR `background-jobs`, amendment
//! "jobs on a project Sprite").
//!
//! The link of a command to a Sprite does not last for a long build. So zerg
//! starts the code apart from the link, and `lg` polls it. The code holds
//! its project Sprite awake with a task of that Sprite, and zerg ends a job
//! that nobody polls for ten minutes.
//!
//! The registry of `crate::jobs` holds the job as it holds each other one:
//! the same ids, the same tools and the same wake at the end.

use std::fmt::Write as _;
use std::sync::Arc;
use std::time::Duration;

use autumn_harvest_agent::{AgentError, ToolContext};
use littleguy_core::{Project, call_key};
use serde_json::{Value, json};
use tokio::sync::oneshot;
use tokio::time::Instant;

use super::sprite::{RUNTIMES, WHERE, check_runtime, refuse_fields, run_key, zerg_failed};
use super::zerg::{JobSeen, RunCall, ZergError};
use super::{Projects, refuse};
use crate::jobs::{Ended, Entry, JobId, Jobs, StartJob, Work, now_ms, tail};

/// The default wall clock of a job, in seconds.
const DEFAULT_SECS: u64 = 3_600;

/// The longest wall clock of a job, in seconds. zerg has the same bound.
const MAX_SECS: u64 = 4 * 3_600;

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
/// zerg started it.
///
/// # Errors
///
/// Returns why the job is refused, or why zerg did not start it.
pub async fn start(
    jobs: &Arc<Jobs>,
    projects: &Arc<Projects>,
    job: StartJob,
    ctx: &ToolContext,
) -> Result<JobId, AgentError> {
    start_at(jobs, projects, job, ctx, PACE).await
}

/// [`start`] with the times of `pace`.
pub(super) async fn start_at(
    jobs: &Arc<Jobs>,
    projects: &Arc<Projects>,
    job: StartJob,
    ctx: &ToolContext,
    pace: Pace,
) -> Result<JobId, AgentError> {
    let project = projects
        .project(job.project.as_deref().unwrap_or_default())?
        .clone();
    projects.sprite_route(&project, ctx, true)?;
    refuse_fields(
        projects,
        &json!({"args": job.args, "stdin": job.stdin, "files": job.files, "env": job.env}),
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
    let remote = Remote {
        #[cfg(feature = "subthreads")]
        _work_tree: projects.hold_for_job(&project),
        projects: Arc::clone(projects),
        project,
        key: run_key(ctx),
        pace,
    };
    let entry = Entry {
        runtime: job.runtime.clone(),
        project: Some(remote.project.name.clone()),
    };
    let (told, started) = oneshot::channel();
    let id = jobs.enter(&call_key(ctx), entry, |work| async move {
        let begun = remote.begin(&job, timeout_secs).await;
        let failed = begun.is_err();
        told.send(begun).ok();
        if failed {
            return None;
        }
        Some(remote.follow(&work).await)
    })?;
    tokio::select! {
        // A retried call finds the first job, and its sender is gone.
        begun = started => begun.unwrap_or(Ok(()))?,
        () = ctx.cancel.cancelled() => {
            // The model never hears the id, so nobody would stop the job.
            jobs.cancel(id.as_str()).ok();
            return Err(refuse("the call was cancelled, so the job stops"));
        }
    }
    Ok(id)
}

/// A job on a project Sprite.
struct Remote {
    /// Keeps the other conversations out of the work tree until the job
    /// ends.
    #[cfg(feature = "subthreads")]
    _work_tree: Option<crate::subthreads::holds::JobHold>,
    projects: Arc<Projects>,
    project: Project,
    key: String,
    pace: Pace,
}

/// Whether a later try can pass: zerg or the Sprite gave no answer.
const fn may_pass(error: &ZergError) -> bool {
    !matches!(error.status(), Some(status) if status < 500 && status != 429)
}

impl Remote {
    /// Starts the code. A failure of the Sprite or of the link gets
    /// another try.
    async fn begin(&self, job: &StartJob, timeout_secs: u64) -> Result<(), AgentError> {
        let zerg = self.projects.zerg()?;
        let call = RunCall {
            key: &self.key,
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
                    zerg.stop(&self.project.name, &self.key).await.ok();
                }
                return Err(zerg_failed(&self.project, &error));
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
                stopping = zerg.stop(name, &self.key).await.is_ok();
            }
            pause = if cancelled {
                self.pace.first
            } else {
                (pause * 2).min(self.pace.most)
            };
            match zerg.poll(name, &self.key).await {
                Ok(seen) => {
                    answered = Instant::now();
                    if let Some(ended) = end_of(&seen) {
                        return ended;
                    }
                    work.live.send_replace(tail(&seen.tail).0);
                }
                Err(error) if may_pass(&error) && answered.elapsed() < self.pace.give_up => {
                    tracing::warn!(project = %name, %error, "a poll of a job failed");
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
