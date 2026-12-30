//! The `run_code` tool of the `host` backend (ADR
//! `code-runs-unasked-on-a-throwaway-box`).
//!
//! The engine tool tells the model that each call starts clean in an
//! isolated sandbox, cuts each stream to 2000 characters, and mounts the
//! workspace. None of that fits code that runs in a work folder whose
//! files persist. So this tool keeps the name, the input and the engine
//! run, and says what the host does. It returns each stream as the
//! capture kept it, bounded only by the output limit of the call (ADR
//! 0034).
//!
//! It keeps the name `run_code`, so the approval gate holds it as it holds
//! the engine tool.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use autumn_harvest::sandbox::{
    IDEMPOTENCY_KEY_ENV, NetworkPolicy, RunOptions, RunStatus, SandboxOutcome, SandboxRequest,
    SandboxRuntime,
};
use autumn_harvest_agent::sandbox::{SandboxTool, tool_error};
use autumn_harvest_agent::{AgentError, BoxFuture, Tool, ToolContext, ToolEffect};
use littleguy_core::refusal::{as_refusal, refused};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

/// The `run_code` tool on a runtime of the `host` backend.
#[derive(Debug, Clone)]
pub struct HostCode {
    runtime: Arc<SandboxRuntime>,
    description: String,
}

impl HostCode {
    /// The tool on `runtime`, whose code runs in `work_dir`.
    #[must_use]
    pub fn new(runtime: Arc<SandboxRuntime>, work_dir: &Path) -> Self {
        let description = description(&runtime, work_dir, false);
        Self {
            runtime,
            description,
        }
    }

    /// The tool on a Seatbelt runtime, with the same persistent work folder.
    #[must_use]
    pub fn seatbelt(runtime: Arc<SandboxRuntime>, work_dir: &Path) -> Self {
        let description = description(&runtime, work_dir, true);
        Self {
            runtime,
            description,
        }
    }

    /// Wraps the tool in an `Arc` for a harness.
    #[must_use]
    pub fn shared(self) -> Arc<dyn Tool> {
        Arc::new(self)
    }
}

/// What the tool tells the model.
fn description(runtime: &SandboxRuntime, work_dir: &Path, seatbelt: bool) -> String {
    let policy = runtime.policy();
    let runtimes: Vec<&str> = policy.runtimes.keys().map(String::as_str).collect();
    let dir = work_dir.display();
    let access = match (seatbelt, policy.network) {
        (true, NetworkPolicy::Deny) => {
            "Seatbelt allows writes in the work folder and scratch space. It denies network access."
        }
        (true, NetworkPolicy::Allow) => {
            "Seatbelt allows IP networking and writes in the work folder and scratch space."
        }
        (false, _) => {
            "There is no isolation: the code runs as the user of the assistant, with the network."
        }
    };
    format!(
        "Run code on this machine, in {dir}, and get its exit status, exit code, stdout, \
         stderr and output files. Runtimes: {}. {access} Files in {dir} persist between calls, so a \
         later call sees what an earlier one wrote. They are not in your workspace, so \
         read_file and grep_files never see them: read them here, such as with cat, sed or \
         grep. The code file and the `files` of the \
         call go to a scratch folder beside each other, which the call removes. `outputs` \
         are paths relative to {dir}. A non-zero exit is a normal result: read stderr and \
         fix the code. The call ends when its main process exits, and each process that it \
         left behind dies with it. The wall clock limit is {} ms by default and {} ms at \
         most.",
        runtimes.join(", "),
        policy.default_limits.wall_clock_ms,
        policy.max_limits.wall_clock_ms,
    )
}

impl Tool for HostCode {
    fn name(&self) -> &str {
        crate::sandbox::TOOL
    }

    fn description(&self) -> &str {
        &self.description
    }

    /// The input of the engine tool.
    fn input_schema(&self) -> Value {
        SandboxTool::new(Arc::clone(&self.runtime)).input_schema()
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Value, AgentError>> {
        Box::pin(async move {
            if let Some(why) = crate::sandbox::empty_call(self.name(), &input, Some(self)) {
                return Err(refused(why));
            }
            let request: SandboxRequest = serde_json::from_value(input)
                .map_err(|e| refused(format!("the input is not a valid request: {e}")))?;
            // The run gives the same error for a request that the policy
            // denies and for some failures of the code. Only the first one
            // changed nothing, so the check runs here first.
            self.runtime
                .policy()
                .plan(&request)
                .map_err(|e| as_refusal(tool_error(&e)))?;
            // The run, the step and the call id form an idempotency key,
            // as the engine tool sets it.
            let mut engine_env = BTreeMap::new();
            engine_env.insert(
                IDEMPOTENCY_KEY_ENV.to_owned(),
                format!("{}:{}:{}", ctx.run_id.as_str(), ctx.step, ctx.call_id),
            );
            let options = RunOptions {
                engine_env,
                time_left: None,
            };
            let outcome = self
                .runtime
                .run_with(&request, options, &CancellationToken::new())
                .await
                .map_err(|e| tool_error(&e))?;
            Ok(view(&outcome))
        })
    }

    /// The code works on the files of the work folder, not the workspace.
    fn uses_workspace(&self) -> bool {
        false
    }

    /// Code can change files outside the assistant's workspace.
    fn effect(&self) -> ToolEffect {
        ToolEffect::External
    }
}

/// The view of `outcome` that the model reads: each stream and each text
/// output whole, as the capture kept it.
#[must_use]
pub fn view(outcome: &SandboxOutcome) -> Value {
    let exit_code = match outcome.status {
        RunStatus::Exited { code } => Some(code),
        RunStatus::Signaled { .. } | RunStatus::TimedOut => None,
    };
    let outputs: Vec<Value> = outcome
        .outputs
        .iter()
        .map(|file| {
            std::str::from_utf8(&file.content).map_or_else(
                |_| json!({"path": file.path, "bytes": file.content.len(), "binary": true}),
                |text| json!({"path": file.path, "bytes": file.content.len(), "text": text}),
            )
        })
        .collect();
    let skipped: Vec<Value> = outcome
        .skipped_outputs
        .iter()
        .map(|skip| json!({"path": skip.path, "reason": skip.reason}))
        .collect();
    json!({
        "status": outcome.status,
        "exit_code": exit_code,
        "stdout": outcome.stdout,
        "stderr": outcome.stderr,
        "stdout_bytes": outcome.stdout_bytes,
        "stderr_bytes": outcome.stderr_bytes,
        "stdout_truncated": outcome.stdout_truncated,
        "stderr_truncated": outcome.stderr_truncated,
        "outputs": outputs,
        "skipped_outputs": skipped,
        "duration_ms": outcome.duration_ms,
    })
}

#[cfg(test)]
mod tests;
