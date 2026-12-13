//! The `ENDS` edge from a new fact to an older entry that it made false
//! (ADR `a-fact-ends-what-it-makes-false`).
//!
//! The check ends the older entry with a remove, as any edit does. The
//! node of the entry stays, with `ended_ms`, so `recall` finds it as not
//! current and `as_of` finds it as it was. Then the check links the new
//! fact to it, and records the new fact in `ended_by`. A remove keeps no
//! `live` key, so the check reads the node of the entry before the remove.

use autumn_harvest_agent::AgentError;
use autumn_harvest_agent::memory::MemoryScope;
use serde_json::Value;

use super::graph::{ENDS, FACT, find_one, join, patch};
use super::{AletheiaStores, agent, edges};

impl AletheiaStores {
    /// The node of the current entry `text` of `block` in `scope`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read.
    pub async fn live_fact(
        &self,
        scope: &MemoryScope,
        block: &str,
        text: &str,
    ) -> Result<Option<u64>, AgentError> {
        let live = join(&[scope.as_str(), block, text]);
        self.db
            .read(move |tx| Ok(find_one(tx, FACT, "live", &live)?.map(|node| node.id)))
            .await
            .map_err(|e| agent(&e))
    }

    /// Links the current fact `by` of `block` in `scope` to the ended node
    /// `old` with `ENDS`, and records `by` in `ended_by` of `old`. Returns
    /// false when `by` is no current fact: the edge then waits for no one.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read or write.
    pub async fn link_end(
        &self,
        old: u64,
        scope: &MemoryScope,
        block: &str,
        by: &str,
    ) -> Result<bool, AgentError> {
        let _writer = self.writer.lock().await;
        let live = join(&[scope.as_str(), block, by]);
        let by = by.to_owned();
        self.db
            .write(move |tx| {
                let Some(fact) = find_one(tx, FACT, "live", &live)? else {
                    return Ok(false);
                };
                edges::link(tx, fact.id, old, ENDS)?;
                tx.update_node(old, &patch(vec![("ended_by", Value::from(by))]))?;
                Ok(true)
            })
            .await
            .map_err(|e| agent(&e))
    }
}
