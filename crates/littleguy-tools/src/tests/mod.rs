//! Tests of the tools against local servers. They need no network.

use autumn_harvest_agent::{RunId, ToolContext, WorkspaceHandle};

mod files;
#[cfg(feature = "web")]
mod web;

fn ctx(workspace: Option<WorkspaceHandle>) -> ToolContext {
    ToolContext {
        workspace,
        ..ToolContext::new(RunId::new("run-1"), String::from("call-1"))
    }
}
