//! The fill of embeddings in the background (ADR
//! `embeddings-fill-in-the-background`).
//!
//! A node can wait for its vector. The embedder failed at its write, the
//! memory moved to a model of other dimensions, or the model changed. The
//! store opens at once in each case, and a background task fills the
//! vectors while the agent serves.
//!
//! The fill never holds the write lock across a call to the embedder. It
//! reads the nodes that wait, embeds one batch with no lock, and then takes
//! the lock for one short write. That write reads each node again and skips
//! a node that a write changed, embedded or removed since the read. So a memory
//! write waits at most for one batch write, never for the model.

use std::sync::{Mutex, PoisonError};

use autumn_harvest_agent::{AgentError, ErrorKind};
use autumn_plugin_aletheiadb::{AletheiaDbError, NodeView};
use serde_json::Value;

use super::graph::{EMBEDDING, find_all, patch, vector};
use super::reembed::{EMBEDDED, Settings, input};
use super::{AletheiaStores, agent, now_ms};
use crate::memory_health::Fill;

/// True when `node` has no vector of `dims` values.
pub(super) fn waits(node: &NodeView, dims: usize) -> bool {
    node.properties
        .get(EMBEDDING)
        .and_then(Value::as_array)
        .is_none_or(|values| values.len() != dims)
}

/// One node that waits: its id, its label and the text to embed.
type Waiting = (u64, &'static str, String);

/// The state of the fill of one store.
#[derive(Debug, Default)]
pub(super) struct Filler {
    /// Held while one pass runs, so two passes never embed one node twice.
    gate: tokio::sync::Mutex<()>,
    /// The progress that the health reports.
    progress: Mutex<Fill>,
}

impl Filler {
    /// The progress of the last pass, or of the pass that runs.
    pub(super) fn progress(&self) -> Fill {
        self.progress
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn update(&self, change: impl FnOnce(&mut Fill)) {
        change(&mut self.progress.lock().unwrap_or_else(PoisonError::into_inner));
    }
}

impl AletheiaStores {
    /// Embeds each node that waits for a vector. Returns how many it
    /// embedded. A second call while a pass runs returns 0 at once.
    ///
    /// A call that may pass on a retry waits and tries again, up to
    /// `settings.tries` times for one batch. A rate limit also halves the
    /// batch. The nodes that stay wait for the next pass.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read or write, or the
    /// embedder fails for good.
    pub async fn fill(&self, settings: &Settings) -> Result<usize, AgentError> {
        let Ok(_gate) = self.filler.gate.try_lock() else {
            return Ok(0);
        };
        let result = self.fill_now(settings).await;
        self.filler.update(|fill| {
            fill.running = false;
            fill.finished_ms = Some(now_ms());
            fill.last_error = result.as_ref().err().map(ToString::to_string);
        });
        result
    }

    async fn fill_now(&self, settings: &Settings) -> Result<usize, AgentError> {
        let dims = self.embedder.dimensions() as usize;
        let mut queue = self.waiting(dims).await?;
        let total = queue.len() as u64;
        self.filler.update(|fill| {
            fill.running = total > 0;
            fill.waiting = total;
            fill.done = 0;
        });
        if queue.is_empty() {
            return Ok(0);
        }
        tracing::info!(total, "the memory fills the vectors that wait");
        let mut done = 0;
        let mut size = settings.batch.max(1);
        let mut tries = 0_u32;
        let mut wait = settings.first_wait;
        while !queue.is_empty() {
            let take = size.min(queue.len());
            let texts: Vec<String> = queue[..take].iter().map(|(_, _, t)| t.clone()).collect();
            match self.embedder.embed(&texts).await {
                Ok(vectors) if vectors.len() == take && vectors.iter().all(|v| v.len() == dims) => {
                    let batch: Vec<(Waiting, Vec<f32>)> =
                        queue.drain(..take).zip(vectors).collect();
                    done += self.store_batch(batch, dims).await?;
                    let left = queue.len() as u64;
                    self.filler.update(|fill| {
                        fill.done = total - left;
                    });
                    tries = 0;
                    wait = settings.first_wait;
                }
                Ok(_) => {
                    return Err(AgentError::new(
                        ErrorKind::Decode,
                        format!(
                            "the embedder answered another number of vectors, or vectors that \
                             do not have {dims} values"
                        ),
                    ));
                }
                Err(error) if error.kind().is_retryable() && tries + 1 < settings.tries => {
                    tries += 1;
                    if error.kind() == ErrorKind::RateLimited {
                        size = (take / 2).max(1);
                    }
                    tracing::warn!(%error, wait_ms = wait.as_millis(), batch = size, "the fill waits for the embedder");
                    tokio::time::sleep(wait).await;
                    wait = (wait * 2).min(settings.max_wait);
                }
                Err(error) => return Err(error),
            }
        }
        tracing::info!(done, "the memory filled the vectors that waited");
        Ok(done)
    }

    /// The nodes that wait for a vector of `dims` values and have a text.
    async fn waiting(&self, dims: usize) -> Result<Vec<Waiting>, AgentError> {
        self.db
            .read(move |tx| {
                let mut out = Vec::new();
                for label in EMBEDDED {
                    for node in find_all(tx, label, "kind", label)? {
                        if waits(&node, dims)
                            && let Some(text) = input(label, &node)
                        {
                            out.push((node.id, label, text));
                        }
                    }
                }
                Ok(out)
            })
            .await
            .map_err(|e| agent(&e))
    }

    /// Writes one batch of vectors under the write lock. It skips a node
    /// whose text changed, that has its vector, or that went, since the
    /// read.
    async fn store_batch(
        &self,
        batch: Vec<(Waiting, Vec<f32>)>,
        dims: usize,
    ) -> Result<usize, AgentError> {
        let _writer = self.writer.lock().await;
        self.db
            .write(move |tx| {
                let mut stored = 0;
                for ((id, label, text), values) in &batch {
                    // A clear can retract a node while its batch embeds. It
                    // has nothing left to fill, so the batch goes on.
                    let node = match tx.get_node(*id) {
                        Err(AletheiaDbError::NotFound(_)) => continue,
                        found => found?,
                    };
                    if waits(&node, dims) && input(label, &node).as_ref() == Some(text) {
                        tx.update_node(*id, &patch(vec![(EMBEDDING, vector(values))]))?;
                        stored += 1;
                    }
                }
                Ok(stored)
            })
            .await
            .map_err(|e| agent(&e))
    }

    /// Takes the vector off each node that has one, in one write. A start
    /// with a new model of the same dimensions calls it: an old vector and
    /// a new query do not compare, so the node waits for the fill instead.
    /// Returns how many vectors it took off.
    pub(super) async fn clear_vectors(&self) -> Result<usize, AgentError> {
        let _writer = self.writer.lock().await;
        self.db
            .write(move |tx| {
                let mut cleared = 0;
                for label in EMBEDDED {
                    for node in find_all(tx, label, "kind", label)? {
                        if node
                            .properties
                            .get(EMBEDDING)
                            .is_some_and(|value| !value.is_null())
                        {
                            tx.update_node(node.id, &patch(vec![(EMBEDDING, Value::Null)]))?;
                            cleared += 1;
                        }
                    }
                }
                Ok(cleared)
            })
            .await
            .map_err(|e| agent(&e))
    }
}
