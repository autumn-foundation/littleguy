//! How an edit goes through the wrappers of the memory store.
//!
//! The engine sends an edit in one of two ways. Under `[reversibility] mode
//! = "enforce"` it asks what the edit changed, so an undo can take it back
//! (ADR `a-memory-edit-takes-back-its-own-write`). Else it only applies the
//! edit. Each wrapper treats the text of both the same way, so it takes the
//! route as a value and has one path.

use std::collections::BTreeSet;

use autumn_harvest_agent::AgentError;
use autumn_harvest_agent::memory::{EditKey, MemoryOp, MemoryScope, MemoryStore, Tracked};

/// Whether the store tells what an edit changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// The store applies the edit, and tells no undo.
    Plain,
    /// The store applies the edit, and tells its undo.
    Tracked,
}

impl Route {
    /// Sends `op` to `store` on this route.
    ///
    /// # Errors
    ///
    /// Returns the error of the store.
    pub async fn send(
        self,
        store: &dyn MemoryStore,
        scope: &MemoryScope,
        op: MemoryOp,
        key: &EditKey,
        labels: &BTreeSet<String>,
    ) -> Result<Tracked, AgentError> {
        match self {
            Self::Plain => store
                .apply_labelled(scope, op, key, labels)
                .await
                .map(|block| Tracked::new(block, None)),
            Self::Tracked => store.apply_tracked(scope, op, key, labels).await,
        }
    }
}
