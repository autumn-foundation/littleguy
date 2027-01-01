//! The workspace files that go with the code (ADR
//! `a-run-brings-the-files-it-needs`).
//!
//! The engine copies each workspace file into each `run_code` call, and
//! asks for each one back. Its policy bounds the files, the outputs and the
//! bytes of a call. So a workspace that outgrew a bound made every call
//! fail, even one that read no file.
//!
//! Here a call names what it needs in `workspace`. A call that names
//! nothing gets the whole workspace while that fits. After that it runs
//! with no workspace file, and its answer says so.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use autumn_harvest::sandbox::{SandboxFile, SandboxPolicy, SandboxRequest};
use autumn_harvest_agent::reversibility::Reversibility;
use autumn_harvest_agent::sandbox::{SandboxTool, tool_error};
use autumn_harvest_agent::{
    AgentError, BoxFuture, Tool, ToolContext, ToolEffect, Workspace, WorkspaceFile, WorkspaceHandle,
};
use base64::Engine as _;
use littleguy_core::refusal::{as_refusal, refused};
use serde_json::{Value, json};

use super::Runtime;

/// The key of a call that names its workspace files.
pub const KEY: &str = "workspace";

/// The files of a workspace, by path.
pub type Files = BTreeMap<String, WorkspaceFile>;

/// The workspace files of one call.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Picked {
    /// The files that go with the code.
    pub files: Files,
    /// What the model reads when the workspace stayed behind.
    pub note: Option<String>,
}

/// The schema of [`KEY`].
#[must_use]
pub fn schema() -> Value {
    json!({
        "type": "array",
        "items": {"type": "string"},
        "description": "The workspace files and folders to copy beside the code, such as \
                        `notes/a.md` or `notes`. [] copies none. Leave it out for the whole \
                        workspace, when it fits.",
    })
}

/// How many workspace files a call on `policy` can bring. With `back`, each
/// file also comes back, so the bound of the outputs counts too.
fn most_files(policy: &SandboxPolicy, back: bool) -> usize {
    // The code file counts as one file.
    let files = policy.sizes.max_files.saturating_sub(1);
    if back {
        files.min(policy.sizes.max_outputs)
    } else {
        files
    }
}

/// What a tool on `policy` says of the workspace files.
#[must_use]
pub fn told(policy: &SandboxPolicy, back: bool) -> String {
    format!(
        "A call takes at most {} workspace files and {} KiB of input. A larger workspace \
         stays behind unless you name the files that the code needs in `workspace`.",
        most_files(policy, back),
        policy.sizes.max_input_bytes / 1024,
    )
}

/// The files of `all` that go with `request`, which holds no workspace file
/// yet. `names` is the [`KEY`] of the call. With `back`, each file also
/// comes back as an output.
///
/// # Errors
///
/// Returns a refusal when a name matches no file, or when the named files
/// pass a bound of `policy`.
pub fn pick(
    policy: &SandboxPolicy,
    request: &SandboxRequest,
    all: &Files,
    names: Option<&[String]>,
    back: bool,
) -> Result<Picked, AgentError> {
    let files = match names {
        Some(names) => named(all, names)?,
        None => all.clone(),
    };
    // The run refuses a call that is bad on its own, with the reason.
    if files.is_empty() || policy.plan(request).is_err() {
        return Ok(Picked::default());
    }
    let Err(why) = fits(policy, request, &files, back) else {
        return Ok(Picked { files, note: None });
    };
    let most = most_files(policy, back);
    if names.is_some() {
        return Err(refused(format!(
            "the files of `workspace` do not fit in the call, so nothing ran: {why}. Name \
             fewer files, at most {most}."
        )));
    }
    Ok(Picked {
        files: Files::new(),
        note: Some(format!(
            "The code ran with no workspace file, because the whole workspace ({} files) does \
             not fit in a call: {why}. When the code needs workspace files, call again and name \
             them in `workspace`, at most {most}.",
            all.len()
        )),
    })
}

/// The files of `all` that `names` match. A name is a file, or a folder
/// with each file below it.
fn named(all: &Files, names: &[String]) -> Result<Files, AgentError> {
    let mut files = Files::new();
    for name in names {
        let path = name.trim().trim_start_matches("./").trim_end_matches('/');
        let whole = path.is_empty() || path == ".";
        let mut found = false;
        for (at, file) in all {
            let below = at
                .strip_prefix(path)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
            if whole || below {
                found = true;
                files.insert(at.clone(), file.clone());
            }
        }
        if !found {
            return Err(refused(format!(
                "the workspace has no file or folder `{name}`, so nothing ran. list_files shows \
                 what it has"
            )));
        }
    }
    Ok(files)
}

/// Whether `files` fit in `request` on `policy`. The error is the reason
/// of the engine.
fn fits(
    policy: &SandboxPolicy,
    request: &SandboxRequest,
    files: &Files,
    back: bool,
) -> Result<(), String> {
    // A large workspace fails here, before the copy of its content.
    let given: BTreeSet<&str> = request.files.iter().map(|f| f.path.as_str()).collect();
    let count = files
        .keys()
        .filter(|path| !given.contains(path.as_str()))
        .count()
        + given.len()
        + 1;
    if count > policy.sizes.max_files {
        return Err(format!(
            "{count} files exceed the limit of {} (the code file counts as one)",
            policy.sizes.max_files
        ));
    }
    let mut request = request.clone();
    for file in to_sandbox(files) {
        if back && !request.outputs.contains(&file.path) {
            request.outputs.push(file.path.clone());
        }
        if !given.contains(file.path.as_str()) {
            request.files.push(file);
        }
    }
    policy
        .plan(&request)
        .map(drop)
        .map_err(|error| error.message())
}

/// `files` as the input files of a sandbox.
#[must_use]
pub fn to_sandbox(files: &Files) -> Vec<SandboxFile> {
    files
        .iter()
        .map(|(path, file)| SandboxFile {
            path: path.clone(),
            text: None,
            base64: Some(base64::engine::general_purpose::STANDARD.encode(&file.data)),
            executable: file.executable,
        })
        .collect()
}

/// The engine tool, with the workspace files that the call names.
#[derive(Debug)]
pub struct WorkFiles {
    inner: SandboxTool,
    runtime: Runtime,
    description: String,
}

impl WorkFiles {
    /// The `run_code` tool on `runtime`.
    #[must_use]
    pub fn new(runtime: Runtime) -> Self {
        let inner = SandboxTool::new(Arc::clone(&runtime));
        let description = format!(
            "{} The files of your workspace are beside the code. When the code changes or \
             deletes one, the workspace changes too. {}",
            inner.description(),
            told(runtime.policy(), true)
        );
        Self {
            inner,
            runtime,
            description,
        }
    }

    /// Wraps the tool in an `Arc` for a harness.
    #[must_use]
    pub fn shared(self) -> Arc<dyn Tool> {
        Arc::new(self)
    }

    /// Takes [`KEY`] out of `input` and picks the files of `workspace`.
    fn picked(
        &self,
        input: &mut Value,
        workspace: Option<&WorkspaceHandle>,
    ) -> Result<Picked, AgentError> {
        let names = names_of(input)?;
        let request: SandboxRequest = serde_json::from_value(input.clone())
            .map_err(|e| refused(format!("the input is not a valid request: {e}")))?;
        let policy = self.runtime.policy();
        // The run gives the same error for a denied request and for some
        // failures of the code. Only the first one changed nothing.
        policy
            .plan(&request)
            .map_err(|e| as_refusal(tool_error(&e)))?;
        workspace.map_or_else(
            || Ok(Picked::default()),
            |workspace| {
                workspace.with(|workspace| {
                    pick(policy, &request, workspace.files(), names.as_deref(), true)
                })
            },
        )
    }
}

/// Takes [`KEY`] out of `input`.
fn names_of(input: &mut Value) -> Result<Option<Vec<String>>, AgentError> {
    let Some(names) = input.as_object_mut().and_then(|input| input.remove(KEY)) else {
        return Ok(None);
    };
    serde_json::from_value(names).map_err(|error| {
        refused(format!(
            "`{KEY}` must be a list of workspace paths, so nothing ran: {error}"
        ))
    })
}

/// A workspace that holds only `files`.
fn part(files: &Files) -> Result<WorkspaceHandle, AgentError> {
    let mut part = Workspace::default();
    for (path, file) in files {
        part.write_file(path, file.clone())?;
    }
    Ok(WorkspaceHandle::new(part))
}

/// Brings each change of `after` back to `workspace`. `before` is what the
/// call got, so a file that stayed behind is never deleted.
fn bring_back(
    workspace: &WorkspaceHandle,
    before: &Files,
    after: &WorkspaceHandle,
) -> Result<(), AgentError> {
    let after = after.snapshot();
    workspace.with(|workspace| {
        for path in before.keys() {
            if after.get(path).is_none() {
                workspace.remove(path);
            }
        }
        for (path, file) in after.files() {
            if before.get(path) == Some(file) {
                continue;
            }
            // An output carries no flag, so a file that stayed behind keeps
            // its own.
            let executable = workspace
                .get(path)
                .map_or(file.executable, |old| old.executable);
            workspace.write_file(
                path,
                WorkspaceFile {
                    data: file.data.clone(),
                    executable,
                },
            )?;
        }
        Ok(())
    })
}

impl Tool for WorkFiles {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn input_schema(&self) -> Value {
        let mut input = self.inner.input_schema();
        input["properties"][KEY] = schema();
        input
    }

    fn execute<'a>(
        &'a self,
        mut input: Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Value, AgentError>> {
        Box::pin(async move {
            let picked = self.picked(&mut input, ctx.workspace.as_ref())?;
            let mut inner = ctx.clone();
            let after = part(&picked.files)?;
            if ctx.workspace.is_some() {
                inner.workspace = Some(after.clone());
            }
            let mut view = self.inner.execute(input, &inner).await?;
            if let Some(workspace) = &ctx.workspace {
                bring_back(workspace, &picked.files, &after)?;
            }
            if let Some(note) = picked.note {
                view["note"] = json!(note);
            }
            Ok(view)
        })
    }

    fn uses_workspace(&self) -> bool {
        self.inner.uses_workspace()
    }

    fn effect(&self) -> ToolEffect {
        self.inner.effect()
    }

    fn reversibility(&self) -> Reversibility {
        self.inner.reversibility()
    }

    fn idempotent(&self) -> bool {
        self.inner.idempotent()
    }

    fn retriable(&self) -> bool {
        self.inner.retriable()
    }
}

#[cfg(test)]
mod tests;
