//! The workspace file tools: `read_file`, `write_file`, `list_files` and
//! `delete_file`.
//!
//! Each tool works on the persistent workspace of the agent. The engine
//! loads it before the call and saves a changed one after a call that
//! succeeds, so a crash never keeps half a change. The workspace checks
//! each path: a path is plain and relative, so it never leaves the
//! workspace.
//!
//! The workspace is a store beside the database, not a folder of the
//! machine. A file on the disk is never in it by itself. A model that does
//! not know this clones a repository, reads it with `read_file` and gets
//! nothing. So `read_file` and `list_files` say it before the call, and a
//! refused path says it after.

use std::sync::Arc;

use autumn_harvest_agent::{AgentError, FnTool, Tool, ToolContext, ToolEffect, WorkspaceHandle};
use littleguy_core::refusal::as_refusal;
use serde_json::{Value, json};

use change::FileChange;

use crate::{offset_field, offset_schema, refuse, text_field, window};

mod change;

/// The most characters that one `read_file` returns.
pub const MAX_READ_CHARS: usize = 100_000;

/// What a refused path tells the model about the workspace.
const NOT_THE_DISK: &str = "The workspace is a store of its own, not a folder of the machine. \
     It never shows a file on the disk, such as a cloned repository. Read that file with the \
     tool that reaches it, such as run_code, if you have one.";

/// The workspace of a call.
fn workspace(ctx: &ToolContext) -> Result<&WorkspaceHandle, AgentError> {
    ctx.workspace
        .as_ref()
        .ok_or_else(|| refuse("this agent has no workspace"))
}

fn path_schema(extra: Option<(&str, &str)>) -> Value {
    let mut properties = json!({
        "path": {"type": "string", "description": "A relative path, such as notes/todo.md."}
    });
    let mut required = vec!["path"];
    if let Some((name, description)) = extra {
        properties[name] = json!({"type": "string", "description": description});
        required.push(name);
    }
    json!({"type": "object", "properties": properties, "required": required})
}

/// Reads a window of a file: at most `MAX_READ_CHARS` from `offset`. The
/// result holds the length of the file, so a reader knows where it ends.
/// The schema of `read_file`: a path, and an optional offset.
fn read_schema() -> Value {
    let mut schema = path_schema(None);
    schema["properties"]["offset"] = offset_schema();
    schema
}

fn read(input: &Value, ctx: &ToolContext) -> Result<Value, AgentError> {
    let path = text_field(input, "path")?;
    let offset = offset_field(input)?;
    workspace(ctx)?.with(|files| {
        let file = files.get(path).ok_or_else(|| {
            refuse(format!(
                "there is no file at `{path}` in your workspace. {NOT_THE_DISK}"
            ))
        })?;
        let text =
            std::str::from_utf8(&file.data).map_err(|_| refuse(format!("`{path}` is not text")))?;
        let (text, truncated, length) = window(text, offset, MAX_READ_CHARS);
        Ok(json!({
            "path": path,
            "offset": offset,
            "text": text,
            "truncated": truncated,
            "length": length,
        }))
    })
}

fn list(ctx: &ToolContext) -> Result<Value, AgentError> {
    let files: Vec<Value> = workspace(ctx)?.with(|files| {
        files
            .files()
            .iter()
            .map(|(path, file)| json!({"path": path, "bytes": file.data.len()}))
            .collect()
    });
    Ok(json!({"files": files}))
}

/// The four file tools of the workspace.
#[must_use]
pub fn file_tools() -> Vec<Arc<dyn Tool>> {
    vec![
        FnTool::with_context(
            "read_file",
            "Read a text file of your workspace, a store of its own that does not hold the \
             files on the disk of the machine, such as a cloned repository. A long file comes in windows: `length` is \
             its size in characters, and `offset` starts a window further in. Read on \
             until `offset` plus the characters you got reaches `length`.",
            read_schema(),
            |input, ctx| async move { read(&input, &ctx).map_err(as_refusal) },
        )
        .effect(ToolEffect::ReadOnly)
        .idempotent()
        .uses_workspace()
        .shared(),
        Arc::new(FileChange::Write),
        FnTool::with_context(
            "list_files",
            "List the files of your workspace, with their sizes. The files on the disk of the \
             machine are not in it.",
            json!({"type": "object", "properties": {}}),
            |_input, ctx| async move { list(&ctx).map_err(as_refusal) },
        )
        .effect(ToolEffect::ReadOnly)
        .idempotent()
        .uses_workspace()
        .shared(),
        Arc::new(FileChange::Delete),
    ]
}
