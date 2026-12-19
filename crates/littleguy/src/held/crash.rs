//! Memory stores for tests that fail an edit before or after its commit
//! (issue 315).

use std::sync::Arc;

use autumn_harvest_agent::memory::{EditKey, MemoryBlock, MemoryOp, MemoryScope, MemoryStore};
use autumn_harvest_agent::model::BoxFuture;
use autumn_harvest_agent::{AgentError, ErrorKind};

/// Applies each edit to `inner`, then fails. This acts as a crash before
/// the record of the decision.
#[derive(Debug)]
pub struct AfterCommit {
    /// The store that keeps the edit.
    pub inner: Arc<dyn MemoryStore>,
}

impl MemoryStore for AfterCommit {
    fn load<'a>(
        &'a self,
        scope: &'a MemoryScope,
    ) -> BoxFuture<'a, Result<Vec<MemoryBlock>, AgentError>> {
        self.inner.load(scope)
    }

    fn apply<'a>(
        &'a self,
        scope: &'a MemoryScope,
        op: MemoryOp,
        key: &'a EditKey,
    ) -> BoxFuture<'a, Result<MemoryBlock, AgentError>> {
        Box::pin(async move {
            self.inner.apply(scope, op, key).await?;
            Err(AgentError::new(
                ErrorKind::Unavailable,
                "the process stopped",
            ))
        })
    }
}

/// Fails each edit before it reaches `inner`, as a store that is down.
#[derive(Debug)]
pub struct Down {
    /// The store that the loads read.
    pub inner: Arc<dyn MemoryStore>,
}

impl MemoryStore for Down {
    fn load<'a>(
        &'a self,
        scope: &'a MemoryScope,
    ) -> BoxFuture<'a, Result<Vec<MemoryBlock>, AgentError>> {
        self.inner.load(scope)
    }

    fn apply<'a>(
        &'a self,
        _scope: &'a MemoryScope,
        _op: MemoryOp,
        _key: &'a EditKey,
    ) -> BoxFuture<'a, Result<MemoryBlock, AgentError>> {
        Box::pin(async { Err(AgentError::new(ErrorKind::Unavailable, "the store is down")) })
    }
}
