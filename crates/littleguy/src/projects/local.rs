//! Code in the checkout on this machine (ADR
//! `code-runs-in-the-local-checkout`).
//!
//! The run uses the `[sandbox]` of the owner, with the checkout as its work
//! folder. So the approval rule of `[sandbox]` holds for it, as for each other
//! `run_code` call.

use std::sync::Arc;

use autumn_harvest::sandbox::{RunOptions, RunStatus, SandboxOutcome, SandboxRequest};
use autumn_harvest_agent::sandbox::tool_error;
use autumn_harvest_agent::{AgentError, BoxFuture, ToolContext};
use littleguy_core::Project;
use littleguy_core::refusal::as_refusal;
use serde_json::{Value, json};

use super::code::{Place, RUNTIMES, refuse_fields};
use super::{Projects, refuse, text};
use crate::sandbox::checkout::Checkouts;

/// The wall clock of a run that asks for none, in seconds.
const DEFAULT_TIMEOUT_SECS: u64 = 240;

/// The checkouts on this machine.
#[derive(Debug)]
pub struct LocalCode {
    projects: Arc<Projects>,
    checkouts: Checkouts,
}

impl LocalCode {
    /// The checkouts of `projects`, in the sandbox of `checkouts`.
    #[must_use]
    pub const fn new(projects: Arc<Projects>, checkouts: Checkouts) -> Self {
        Self {
            projects,
            checkouts,
        }
    }

    /// The wall clock that `input` asks for, or the default.
    fn timeout(&self, input: &Value) -> Result<u64, AgentError> {
        let most = self.longest_secs();
        if input["timeout_secs"].is_null() {
            return Ok(DEFAULT_TIMEOUT_SECS.min(most));
        }
        littleguy_core::tool_args::whole_u64(&input["timeout_secs"])
            .filter(|secs| (1..=most).contains(secs))
            .ok_or_else(|| {
                refuse(format!(
                    "`timeout_secs` is from 1 to {most} in a checkout. The owner raises it with \
                     `timeout_secs` in [sandbox.limits.max]"
                ))
            })
    }

    /// Runs the code of `input` in the checkout of `project`.
    async fn run_in(
        &self,
        project: &Project,
        input: &Value,
        ctx: &ToolContext,
    ) -> Result<Value, AgentError> {
        refuse_fields(&self.projects, input, "a checkout")?;
        let mut request = SandboxRequest::new(text(input, "runtime")?, text(input, "code")?);
        if !input["limits"].is_null() {
            request.limits = serde_json::from_value(input["limits"].clone())
                .map_err(|error| refuse(format!("`limits` is not valid: {error}")))?;
        }
        if request.limits.timeout_ms.is_none() || !input["timeout_secs"].is_null() {
            request.limits.timeout_ms = Some(self.timeout(input)?.saturating_mul(1_000));
        }
        // The route checks the switch of the project for a run that no person
        // watches.
        self.projects
            .on_sprite(project, Some(ctx.run_id.as_str()))?;
        // No edit, sync or cleanup touches the checkout while the code runs.
        #[cfg(feature = "subthreads")]
        let _writes = self.projects.checkout(project).await;
        let git = self.projects.git(project);
        if !git.exists() {
            return Err(refuse(format!(
                "{} is not checked out. Call project_sync first",
                project.name
            )));
        }
        let runtime = self
            .checkouts
            .runtime(&git.work_tree)
            .map_err(|error| refuse(format!("the checkout sandbox does not start: {error:#}")))?;
        // A call that the policy denies ran nothing.
        runtime
            .policy()
            .plan(&request)
            .map_err(|error| as_refusal(tool_error(&error)))?;
        let outcome = runtime
            .run_with(&request, RunOptions::default(), &ctx.cancel)
            .await
            .map_err(|error| tool_error(&error))?;
        Ok(answer(project, &outcome))
    }
}

/// What the model reads of a run.
fn answer(project: &Project, outcome: &SandboxOutcome) -> Value {
    let mut answer = json!({
        "project": project.name,
        "exit_code": null,
        "timed_out": outcome.status == RunStatus::TimedOut,
        "stdout": outcome.stdout,
        "stderr": outcome.stderr,
    });
    match outcome.status {
        RunStatus::Exited { code } => answer["exit_code"] = json!(code),
        RunStatus::Signaled { signal } => answer["signal"] = json!(signal),
        RunStatus::TimedOut => {}
    }
    if outcome.stdout_truncated || outcome.stderr_truncated {
        answer["note"] = json!(
            "a stream was cut at the output limit. Write the output to a file in the checkout, \
             and read the part that you need in a later run"
        );
    }
    answer
}

impl Place for LocalCode {
    fn takes(&self, project: &Project) -> bool {
        !project.sprite
    }

    fn told(&self, names: &[&str]) -> String {
        format!(
            "With `project`, the code runs in the checkout of that project on this machine ({}), \
             with `runtime` ({}), `code` and `timeout_secs` (1 to {}, {} by default). {} What it \
             changes in the checkout stays, such as the files of a build. git does not work \
             there: use project_status for the changes and propose_branch to push them. Its \
             output is outside text. A process that it starts ends with the call.",
            names.join(", "),
            RUNTIMES.join(", "),
            self.longest_secs(),
            DEFAULT_TIMEOUT_SECS.min(self.longest_secs()),
            self.checkouts.reach(),
        )
    }

    fn longest_secs(&self) -> u64 {
        self.checkouts.longest().as_secs().max(1)
    }

    fn run<'a>(
        &'a self,
        project: &'a Project,
        input: Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Value, AgentError>> {
        Box::pin(async move { self.run_in(project, &input, ctx).await })
    }
}

#[cfg(test)]
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod tests;
