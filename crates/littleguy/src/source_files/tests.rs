use autumn_harvest_agent::{FnTool, RunId, Workspace};
use serde_json::json;

use super::*;

const SCOPE: &str = "agent:assistant/mark";

fn files(root: &std::path::Path) -> (Files, WorkspaceStore) {
    let newest = Arc::new(Newest::default());
    let codecs = PayloadCodecs::default();
    let store = crate::workspace_blobs::followed(root.into(), codecs.clone(), Arc::clone(&newest));
    let files = Files::new(root.into(), codecs, String::from(SCOPE), newest);
    (files, store)
}

fn tool(effect: ToolEffect) -> Arc<dyn Tool> {
    FnTool::with_context(
        "tea",
        "Reads.",
        json!({}),
        |_, ctx: ToolContext| async move {
            let files = ctx.workspace.map(|files| files.snapshot());
            Ok(json!(
                files.map(|files| files.read_text("tea").map(str::to_owned))
            ))
        },
    )
    .effect(effect)
    .uses_workspace()
    .shared()
}

fn with_tea(text: &str) -> Workspace {
    let mut workspace = Workspace::default();
    workspace.write("tea", text).unwrap();
    workspace
}

#[tokio::test]
async fn a_run_with_no_workspace_reads_the_files_of_the_assistant() {
    let dir = tempfile::tempdir().unwrap();
    let (files, store) = files(dir.path());
    store.save(SCOPE, 1, &with_tea("green")).await.unwrap();
    let read = SourceFiles::wrap(tool(ToolEffect::ReadOnly), &files);
    let ctx = ToolContext::new(RunId::new("source"), "c-1");
    assert_eq!(read.execute(json!({}), &ctx).await.unwrap(), "green");
}

#[tokio::test]
async fn a_run_with_a_workspace_keeps_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let (files, store) = files(dir.path());
    store.save(SCOPE, 1, &with_tea("green")).await.unwrap();
    let read = SourceFiles::wrap(tool(ToolEffect::ReadOnly), &files);
    let mut ctx = ToolContext::new(RunId::new("main"), "c-1");
    ctx.workspace = Some(WorkspaceHandle::new(with_tea("black")));
    assert_eq!(read.execute(json!({}), &ctx).await.unwrap(), "black");
}

#[tokio::test]
async fn a_tool_that_writes_gets_no_copy() {
    let dir = tempfile::tempdir().unwrap();
    let (files, store) = files(dir.path());
    store.save(SCOPE, 1, &with_tea("green")).await.unwrap();
    let write = SourceFiles::wrap(tool(ToolEffect::Write), &files);
    let ctx = ToolContext::new(RunId::new("source"), "c-1");
    assert_eq!(write.execute(json!({}), &ctx).await.unwrap(), Value::Null);
}
