//! The workspace files of a source run (ADR 0044).
//!
//! The engine gives a run of the `sweep` tool no workspace, so that many
//! runs never write to one store. But a source run gets the file tools of
//! the assistant, and a source is often a file of the workspace. So each
//! file tool that only reads gets a copy of the workspace of the assistant
//! in such a run. The engine saves nothing after the call, so no change of
//! the copy reaches the assistant.

use std::path::PathBuf;
use std::sync::Arc;

use autumn_harvest::payload_codec::PayloadCodecs;
use autumn_harvest_agent::reversibility::{
    Classified, CompensationStatus, Executed, Reconciled, UndoToken,
};
use autumn_harvest_agent::{
    AgentError, BoxFuture, Tool, ToolContext, ToolEffect, WorkspaceHandle, WorkspaceStore,
};
use serde_json::Value;

use crate::workspace_blobs::Newest;

/// The workspace of the assistant as it is now, for the source runs.
#[derive(Clone)]
pub struct Files {
    store: WorkspaceStore,
    scope: String,
    newest: Arc<Newest>,
}

impl std::fmt::Debug for Files {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Files")
            .field("scope", &self.scope)
            .finish_non_exhaustive()
    }
}

impl Files {
    /// The files of `scope` under `root`. `newest` follows the store of the
    /// harness.
    #[must_use]
    pub fn new(root: PathBuf, codecs: PayloadCodecs, scope: String, newest: Arc<Newest>) -> Self {
        Self {
            store: crate::workspace_blobs::reader(root, codecs),
            scope,
            newest,
        }
    }

    /// `ctx` with a copy of the workspace.
    async fn mounted(&self, ctx: &ToolContext) -> Result<ToolContext, AgentError> {
        let workspace = self.newest.load(&self.store, &self.scope).await?;
        let mut ctx = ctx.clone();
        ctx.workspace = Some(WorkspaceHandle::new(workspace));
        Ok(ctx)
    }
}

/// A file tool that reads a copy of the workspace when its run has none.
#[derive(Debug)]
pub struct SourceFiles {
    inner: Arc<dyn Tool>,
    files: Files,
}

impl SourceFiles {
    /// `tool` with `files`, when it reads the workspace and changes
    /// nothing. Each other tool stays as it is.
    #[must_use]
    pub fn wrap(tool: Arc<dyn Tool>, files: &Files) -> Arc<dyn Tool> {
        if !tool.uses_workspace() || tool.effect() != ToolEffect::ReadOnly {
            return tool;
        }
        Self::over(tool, files)
    }

    /// `tool` with `files`, whatever it declares.
    pub(crate) fn over(tool: Arc<dyn Tool>, files: &Files) -> Arc<dyn Tool> {
        Arc::new(Self {
            inner: tool,
            files: files.clone(),
        })
    }
}

impl Tool for SourceFiles {
    crate::tools::forward_tool!();

    fn execute<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Value, AgentError>> {
        if ctx.workspace.is_some() {
            return self.inner.execute(input, ctx);
        }
        Box::pin(async move {
            let ctx = self.files.mounted(ctx).await?;
            self.inner.execute(input, &ctx).await
        })
    }

    fn execute_effect<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Executed, AgentError>> {
        if ctx.workspace.is_some() {
            return self.inner.execute_effect(input, ctx);
        }
        Box::pin(async move {
            let ctx = self.files.mounted(ctx).await?;
            self.inner.execute_effect(input, &ctx).await
        })
    }

    fn reconcile<'a>(
        &'a self,
        input: Value,
        capture: Option<&'a Classified>,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Reconciled, AgentError>> {
        self.inner.reconcile(input, capture, ctx)
    }

    fn compensate<'a>(
        &'a self,
        token: &'a UndoToken,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<CompensationStatus, AgentError>> {
        self.inner.compensate(token, ctx)
    }
}

#[cfg(test)]
mod tests;
