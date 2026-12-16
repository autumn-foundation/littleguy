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
    IDEMPOTENCY_KEY_ENV, RunOptions, RunStatus, SandboxOutcome, SandboxRequest, SandboxRuntime,
};
use autumn_harvest_agent::sandbox::{SandboxTool, tool_error};
use autumn_harvest_agent::{AgentError, BoxFuture, ErrorKind, Tool, ToolContext, ToolEffect};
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
        let description = description(&runtime, work_dir);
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
fn description(runtime: &SandboxRuntime, work_dir: &Path) -> String {
    let policy = runtime.policy();
    let runtimes: Vec<&str> = policy.runtimes.keys().map(String::as_str).collect();
    let dir = work_dir.display();
    format!(
        "Run code on this machine, in {dir}, and get its exit status, exit code, stdout, \
         stderr and output files. Runtimes: {}. There is no isolation: the code runs as the \
         user of the assistant, with the network. Files in {dir} persist between calls, so a \
         later call sees what an earlier one wrote. The code file and the `files` of the \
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
            if let Some(why) = empty_call(&input, &self.runtime) {
                return Err(AgentError::new(ErrorKind::Tool, why));
            }
            let request: SandboxRequest = serde_json::from_value(input).map_err(|e| {
                AgentError::new(
                    ErrorKind::Tool,
                    format!("the input is not a valid request: {e}"),
                )
            })?;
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

    /// The code has the network and the files of the machine.
    fn effect(&self) -> ToolEffect {
        ToolEffect::External
    }
}

/// Why `input` cannot run, when it has no `runtime` or no `code`.
///
/// A turn cut at the output cap or at the context window can leave a call
/// with no input. A model then tends to send the same empty call again,
/// and a plain parse error does not stop it. So the error names what the
/// call needs, the likely cause and what to send instead.
fn empty_call(input: &Value, runtime: &SandboxRuntime) -> Option<String> {
    let given = |key: &str| {
        input
            .get(key)
            .and_then(Value::as_str)
            .is_some_and(|text| !text.trim().is_empty())
    };
    let missing = match (given("runtime"), given("code")) {
        (true, true) => return None,
        (false, false) => "`runtime` and `code`",
        (false, true) => "`runtime`",
        (true, false) => "`code`",
    };
    let runtimes: Vec<&str> = runtime
        .policy()
        .runtimes
        .keys()
        .map(String::as_str)
        .collect();
    Some(format!(
        "run_code got no {missing}, so nothing ran. Each call needs `runtime`, one of {}, \
         and `code`, the program to run. A call with no input usually means that a limit \
         cut the turn while it wrote the code. Do not send this call again as it is. Send \
         a shorter program. Or write a long program in parts: each short call appends \
         one part to a file in the work folder, and a last call runs the file.",
        runtimes.join(", "),
    ))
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
