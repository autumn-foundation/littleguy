//! `write_file` and `delete_file` take back their own write (ADR
//! `a-file-write-takes-back-itself`).
//!
//! The engine keeps the workspace as snapshots, and a call that changes it
//! moves the head to a new one. The undo of the call moves the head back.
//! The engine does that itself, for a call whose tool compensates. So the
//! token of a file call has nothing of its own to undo:
//! [`Tool::compensate`] only agrees, and the engine then moves the head.
//!
//! The class is `Clean`. A call changes nothing but the workspace, and only
//! a recorded result moves the head. So no late write lands after an undo.

use autumn_harvest_agent::model::BoxFuture;
use autumn_harvest_agent::reversibility::{
    CompensationStatus, Executed, Inverse, Reversibility, TargetRef, UndoToken,
};
use autumn_harvest_agent::{AgentError, ErrorKind, Tool, ToolContext, ToolEffect};
use littleguy_core::call_key;
use serde_json::{Value, json};

use super::{path_schema, workspace};
use crate::text_field;

/// The target of a file change. The path follows it, when it fits.
const TARGET: &str = "file";

/// A tool that changes one file of the workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FileChange {
    /// `write_file`.
    Write,
    /// `delete_file`.
    Delete,
}

impl FileChange {
    /// Makes the change in the workspace of the call.
    fn run(self, input: &Value, ctx: &ToolContext) -> Result<Value, AgentError> {
        let path = text_field(input, "path")?;
        match self {
            Self::Write => {
                let text = text_field(input, "text")?;
                workspace(ctx)?.with(|files| files.write(path, text))?;
                Ok(json!({"path": path, "bytes": text.len()}))
            }
            Self::Delete => {
                let deleted = workspace(ctx)?.with(|files| files.remove(path));
                Ok(json!({"path": path, "deleted": deleted}))
            }
        }
    }

    /// Makes the change, and returns its answer with its undo token.
    ///
    /// A call that changed nothing gets a token too. With none, it reads as
    /// a call that nobody can take back, and it ends the undo of the steps
    /// before it. An error is a refusal, because the engine saves the
    /// workspace only after a call that succeeds. Any other kind reads as
    /// an unknown outcome, and holds the next call of the tool.
    fn run_with_undo(self, input: &Value, ctx: &ToolContext) -> Result<Executed, AgentError> {
        let answer = self
            .run(input, ctx)
            .map_err(|error| AgentError::new(ErrorKind::Refused, error.message()))?;
        let mut token = UndoToken::new(call_key(ctx), target_of(input), Inverse::Discard)
            .with_idempotent_inverse();
        if let Some(until) = ctx.undo_deadline {
            token = token.with_valid_until(until);
        }
        Ok(Executed::new(answer).with_undo(token))
    }
}

/// The target of the call `input`. A path that is too long for a target
/// stays out of it. The undo does not read the target.
fn target_of(input: &Value) -> TargetRef {
    let path = input["path"].as_str().unwrap_or_default();
    TargetRef::new(format!("{TARGET}:{path}"))
        .or_else(|_| TargetRef::new(TARGET))
        .unwrap_or_default()
}

impl Tool for FileChange {
    fn name(&self) -> &'static str {
        match self {
            Self::Write => "write_file",
            Self::Delete => "delete_file",
        }
    }

    fn description(&self) -> &'static str {
        match self {
            Self::Write => {
                "Write a text file in your workspace. It replaces a file at the same path. \
                 The workspace keeps it across conversations. A run with no one present, such \
                 as a heartbeat, changes the workspace only when the owner allows it. Otherwise \
                 it is refused there."
            }
            Self::Delete => {
                "Delete a file of your workspace. A run with no one present, such as a \
                 heartbeat, changes the workspace only when the owner allows it. Otherwise it \
                 is refused there."
            }
        }
    }

    fn input_schema(&self) -> Value {
        match self {
            Self::Write => path_schema(Some(("text", "The whole content of the file."))),
            Self::Delete => path_schema(None),
        }
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Value, AgentError>> {
        Box::pin(std::future::ready(self.run(&input, ctx)))
    }

    /// A read-only run never saves the workspace, so a write there would
    /// answer success and vanish. As a Write, the engine refuses it. A tick
    /// that the owner lets write the workspace is not read-only, and
    /// littleguy's tick rule allows this tool there because it uses the
    /// workspace.
    fn effect(&self) -> ToolEffect {
        ToolEffect::Write
    }

    fn uses_workspace(&self) -> bool {
        true
    }

    /// A call changes only the workspace of its run, and the engine saves
    /// that workspace after the call ends. A call that a restart starts
    /// again starts from the last saved workspace, so it lands once (issue
    /// #474).
    fn idempotent(&self) -> bool {
        true
    }

    fn reversibility(&self) -> Reversibility {
        Reversibility::Clean
    }

    fn compensates(&self) -> bool {
        true
    }

    fn execute_effect<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Executed, AgentError>> {
        Box::pin(std::future::ready(self.run_with_undo(&input, ctx)))
    }

    /// The engine moves the workspace head back once this agrees. The
    /// call changed nothing outside the workspace.
    fn compensate<'a>(
        &'a self,
        _token: &'a UndoToken,
        _ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<CompensationStatus, AgentError>> {
        Box::pin(std::future::ready(Ok(CompensationStatus::Restored)))
    }
}
