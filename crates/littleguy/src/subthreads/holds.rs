//! Who writes the checkout of a project (ADR
//! `a-littleguy-has-side-threads`).
//!
//! The main chat and its side threads share one checkout for each project.
//! Two turns that edit it at the same time would mix their changes in one
//! branch. So the first turn that writes a project holds it until that turn
//! ends, and another turn reads who holds it.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use autumn_harvest_agent::reversibility::{
    Classified, CompensationStatus, Executed, Reconciled, UndoToken,
};
use autumn_harvest_agent::{AgentError, BoxFuture, ErrorKind, Tool, ToolContext, ToolEffect};
use littleguy_core::subthread::{MAIN_SEAT, takes};
use serde_json::Value;

/// The seat that holds each project.
#[derive(Debug, Default)]
pub struct Holds {
    by: Mutex<BTreeMap<String, u64>>,
}

impl Holds {
    /// Gives `project` to `seat`, unless another seat holds it.
    ///
    /// # Errors
    ///
    /// Returns the seat that holds it.
    pub fn take(&self, project: &str, seat: u64) -> Result<(), u64> {
        let mut by = self.by.lock().unwrap_or_else(PoisonError::into_inner);
        let holder = by.get(project).copied();
        let taken = takes(holder, seat);
        if taken {
            by.insert(project.to_owned(), seat);
        }
        drop(by);
        if taken {
            Ok(())
        } else {
            Err(holder.unwrap_or(seat))
        }
    }

    /// Lets go of each project that `seat` holds, at the end of its turn.
    pub fn release(&self, seat: u64) {
        self.by
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|_, holder| *holder != seat);
    }
}

/// A project tool that writes, which first takes the project.
#[derive(Debug)]
pub struct Held {
    inner: Arc<dyn Tool>,
    holds: Arc<Holds>,
    seat: u64,
}

impl Held {
    /// `inner` for the turns of `seat`. A tool that only reads needs no
    /// hold, so it comes back as it is.
    #[must_use]
    pub fn wrap(inner: Arc<dyn Tool>, holds: &Arc<Holds>, seat: u64) -> Arc<dyn Tool> {
        if inner.effect() == ToolEffect::ReadOnly {
            return inner;
        }
        Arc::new(Self {
            inner,
            holds: Arc::clone(holds),
            seat,
        })
    }

    /// Takes the project that `input` names. An input that names none goes
    /// on: the tool says what it misses.
    fn check(&self, input: &Value) -> Result<(), AgentError> {
        let Some(project) = input.get("project").and_then(Value::as_str) else {
            return Ok(());
        };
        self.holds.take(project, self.seat).map_err(|holder| {
            let who = if holder == MAIN_SEAT {
                String::from("your main chat")
            } else {
                format!("your side thread #{holder}")
            };
            AgentError::new(
                ErrorKind::Tool,
                format!(
                    "{who} works in the project {project} now, so nothing ran. It lets go of \
                     the project when its turn ends. Do other work, or tell the owner"
                ),
            )
        })
    }
}

impl Tool for Held {
    crate::tools::forward_tool!();

    fn execute<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Value, AgentError>> {
        match self.check(&input) {
            Ok(()) => self.inner.execute(input, ctx),
            Err(error) => Box::pin(std::future::ready(Err(error))),
        }
    }

    fn execute_effect<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Executed, AgentError>> {
        match self.check(&input) {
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

    fn edit(ran: &Arc<AtomicUsize>, effect: ToolEffect) -> Arc<dyn Tool> {
        let ran = Arc::clone(ran);
        FnTool::new("project_edit", "Edits.", json!({}), move |_| {
            ran.fetch_add(1, Ordering::SeqCst);
            async { Ok(json!("done")) }
        })
        .effect(effect)
        .shared()
    }

    #[tokio::test]
    async fn one_turn_at_a_time_writes_a_project() {
        let ran = Arc::new(AtomicUsize::new(0));
        let holds = Arc::new(Holds::default());
        let tool = edit(&ran, ToolEffect::External);
        let main = Held::wrap(Arc::clone(&tool), &holds, MAIN_SEAT);
        let third = Held::wrap(tool, &holds, 3);
        let ctx = ToolContext::new(RunId::new("r"), "c-1");
        let docs = json!({"project": "docs"});
        third.execute(docs.clone(), &ctx).await.unwrap();
        third.execute(docs.clone(), &ctx).await.unwrap();
        let error = main.execute(docs.clone(), &ctx).await.unwrap_err();
        assert!(error.message().contains("side thread #3"), "{error}");
        assert!(main.execute_effect(docs.clone(), &ctx).await.is_err());
        // Another project is free.
        main.execute(json!({"project": "site"}), &ctx)
            .await
            .unwrap();
        holds.release(3);
        main.execute(docs.clone(), &ctx).await.unwrap();
        let error = third.execute(docs, &ctx).await.unwrap_err();
        assert!(error.message().contains("main chat"), "{error}");
        assert_eq!(ran.load(Ordering::SeqCst), 4);
    }

    #[tokio::test]
    async fn a_read_takes_no_hold() {
        let ran = Arc::new(AtomicUsize::new(0));
        let holds = Arc::new(Holds::default());
        holds.take("docs", 3).unwrap();
        let read = Held::wrap(edit(&ran, ToolEffect::ReadOnly), &holds, MAIN_SEAT);
        let ctx = ToolContext::new(RunId::new("r"), "c-1");
        read.execute(json!({"project": "docs"}), &ctx)
            .await
            .unwrap();
        assert_eq!(ran.load(Ordering::SeqCst), 1);
    }
}
