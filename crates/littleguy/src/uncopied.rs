//! A tool that refuses a placeholder as an argument (ADR
//! `old-tool-results-are-masked`).
//!
//! The mask hides a long argument of an earlier call. The model can copy
//! that placeholder into a new call. `note` or `write_file` would then
//! write the placeholder over the real text. So each tool refuses such a
//! call before it runs, and the refusal says how to go on.

use std::sync::Arc;

use autumn_harvest_agent::reversibility::{
    Classified, CompensationStatus, Executed, Reconciled, UndoToken,
};
use autumn_harvest_agent::{AgentError, BoxFuture, Tool, ToolContext};
use serde_json::Value;

/// What the model reads when it copies a placeholder.
const COPIED: &str = "an argument is only the placeholder of a text that littleguy hid to save \
                      room, so nothing ran. Give the full text. Read it again first if you need \
                      it.";

/// A tool that runs no call with a copied placeholder.
#[derive(Debug)]
pub struct Uncopied {
    inner: Arc<dyn Tool>,
}

impl Uncopied {
    /// `inner`, behind the check.
    #[must_use]
    pub fn wrap(inner: Arc<dyn Tool>) -> Arc<dyn Tool> {
        Arc::new(Self { inner })
    }
}

/// The refusal of `input`, when it copies a placeholder.
fn check(input: &Value) -> Result<(), AgentError> {
    if crate::masking::copies_placeholder(input) {
        return Err(littleguy_core::refusal::refused(COPIED));
    }
    Ok(())
}

impl Tool for Uncopied {
    crate::tools::forward_tool!();

    fn execute<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Value, AgentError>> {
        match check(&input) {
            Ok(()) => self.inner.execute(input, ctx),
            Err(error) => Box::pin(std::future::ready(Err(error))),
        }
    }

    fn execute_effect<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Executed, AgentError>> {
        match check(&input) {
            Ok(()) => self.inner.execute_effect(input, ctx),
            Err(error) => Box::pin(std::future::ready(Err(error))),
        }
    }

    /// A reconcile asks after a call that may have run, so it always
    /// reaches the tool.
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
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use autumn_harvest_agent::{FnTool, RunId};
    use serde_json::json;

    use super::*;

    #[tokio::test]
    async fn a_copied_placeholder_never_reaches_the_tool() {
        let ran = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&ran);
        let tool = Uncopied::wrap(
            FnTool::new("note", "Writes.", json!({}), move |_| {
                count.fetch_add(1, Ordering::SeqCst);
                async { Ok(json!("saved")) }
            })
            .shared(),
        );
        let ctx = ToolContext::new(RunId::new("r"), "c-1");
        let copied = json!({
            "action": "write",
            "text": "[littleguy hid this text from an earlier call to save room: \
                     3000 characters. The call had the full text.]",
        });
        let error = tool.execute(copied.clone(), &ctx).await.unwrap_err();
        assert!(error.message().contains("Give the full text"), "{error}");
        assert_eq!(error.kind(), autumn_harvest_agent::ErrorKind::Refused);
        assert!(tool.execute_effect(copied, &ctx).await.is_err());
        assert_eq!(ran.load(Ordering::SeqCst), 0);
        tool.execute(json!({"text": "real"}), &ctx).await.unwrap();
        assert_eq!(ran.load(Ordering::SeqCst), 1);
    }
}
