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
use std::time::Duration;

use autumn_harvest_agent::{AgentError, ErrorKind};
use autumn_plugin_aletheiadb::{AletheiaDbError, NodeView, WriteTx, aletheiadb};
use serde_json::Value;

use super::edges::EDGES_PER_WRITE;
use super::graph::{EMBEDDING, Reads, each_node, patch, vector};
use super::reembed::{EMBEDDED, Settings, input};
use super::{AletheiaStores, agent, now_ms};
use crate::memory_health::Fill;

/// The time that one scan of a label gets. The engine reads a clock that
/// runs through a pause of the Sprite, so a shorter time fails the scan at
/// the wake. The limit of the call around the scan counts awake time only.
const SCAN_TIME: Duration = Duration::from_millis(super::CLOCK_LIMIT_MS as u64);

/// True when `node` has no vector of `dims` values.
pub(super) fn waits(node: &NodeView, dims: usize) -> bool {
    node.properties
        .get(EMBEDDING)
        .and_then(Value::as_array)
        .is_none_or(|values| values.len() != dims)
}

/// The nodes of `tx` that the fill embeds: each node with a text and no
/// vector of `dims` values. The move counts them too (issue #241).
pub(super) fn waiting_in(tx: &impl Reads, dims: usize) -> Result<Vec<Waiting>, AletheiaDbError> {
    let mut out = Vec::new();
    for label in EMBEDDED {
        each_node(tx, label, |node| {
            if waits(&node, dims)
                && let Some(text) = input(label, &node)
            {
                out.push((node.id, label, text));
            }
        })?;
    }
    Ok(out)
}

/// The refusals of single texts in a row that stop a pass of the fill.
pub const MAX_REFUSED_IN_A_ROW: u32 = 3;

/// True when an error of `kind` can come from one text of a batch, as an
/// HTTP 400 for a text over the input limit of the model. A retry of the
/// same batch fails again, so the pass splits the batch instead.
const fn refuses_the_text(kind: ErrorKind) -> bool {
    matches!(kind, ErrorKind::Provider)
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
    /// A provider can refuse one text, as a text over its input limit. The
    /// pass then halves the batch until it finds that text, skips it and
    /// goes on, so one text never blocks the rest. The skipped text waits
    /// for the next pass. [`MAX_REFUSED_IN_A_ROW`] refusals of single texts
    /// in a row stop the pass: the provider then refuses each text, as with
    /// a wrong model or URL.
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
            fill.skipped = 0;
            fill.skip_error = None;
        });
        if queue.is_empty() {
            return Ok(0);
        }
        tracing::info!(total, "the memory fills the vectors that wait");
        let mut done = 0;
        let mut size = settings.batch.max(1);
        let mut tries = 0_u32;
        let mut wait = settings.first_wait;
        let mut refused_in_a_row = 0_u32;
        let mut skipped = 0_u64;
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
                        fill.done = total - left - skipped;
                    });
                    tries = 0;
                    wait = settings.first_wait;
                    refused_in_a_row = 0;
                    // A batch that a refusal or a rate limit split grows
                    // back, one doubling for each call that passes.
                    size = size.saturating_mul(2).min(settings.batch.max(1));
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
                Err(error) if refuses_the_text(error.kind()) && take > 1 => {
                    size = (take / 2).max(1);
                }
                Err(error)
                    if refuses_the_text(error.kind())
                        && refused_in_a_row + 1 < MAX_REFUSED_IN_A_ROW =>
                {
                    refused_in_a_row += 1;
                    skipped += 1;
                    let (id, label, _) = queue.remove(0);
                    tracing::warn!(%error, id, label, "the embedder refused one text; it waits for the next pass");
                    self.filler.update(|fill| {
                        fill.skipped += 1;
                        fill.skip_error = Some(error.to_string());
                    });
                }
                Err(error) => return Err(error),
            }
        }
        tracing::info!(done, "the memory filled the vectors that waited");
        Ok(done)
    }

    /// The nodes that wait for a vector of `dims` values and have a text.
    ///
    /// Each pass looks at every node, and most often none waits. So it
    /// streams the nodes inside the engine first, and copies only the nodes
    /// that wait. A vector as a [`Value`] is many times larger.
    async fn waiting(&self, dims: usize) -> Result<Vec<Waiting>, AgentError> {
        let ids = self
            .db
            .with_engine("memory_waiting", move |engine| {
                let mut out = Vec::new();
                for label in EMBEDDED {
                    let nodes = engine.query().scan_label(label).with_timeout(SCAN_TIME);
                    for row in engine.execute_query(nodes.build())? {
                        let row = row?;
                        let Some(node) = row.as_node() else {
                            continue;
                        };
                        let vector = node.properties.get(EMBEDDING);
                        if vector
                            .and_then(|value| value.as_vector())
                            .is_none_or(|values| values.len() != dims)
                        {
                            out.push((node.id.as_u64(), label));
                        }
                    }
                }
                Ok::<_, aletheiadb::Error>(out)
            })
            .await
            .map_err(|e| agent(&e))?;
        self.db
            .read(move |tx| {
                let mut out = Vec::new();
                for (id, label) in ids {
                    let node = match tx.get_node(id) {
                        Err(AletheiaDbError::NotFound(_)) => continue,
                        found => found?,
                    };
                    if waits(&node, dims)
                        && let Some(text) = input(label, &node)
                    {
                        out.push((id, label, text));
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

    /// Takes the vector off each node that has one. A start with a new model
    /// of the same dimensions calls it: an old vector and a new query do not
    /// compare, so the node waits for the fill instead. Returns how many
    /// vectors it took off.
    ///
    /// It writes at most [`EDGES_PER_WRITE`] nodes at a time. The caller
    /// records the new model after it, so a start that stops between two
    /// writes runs it again.
    pub(super) async fn clear_vectors(&self) -> Result<usize, AgentError> {
        let _writer = self.writer.lock().await;
        let held: Vec<u64> = self
            .db
            .read(|tx| {
                let mut held = Vec::new();
                for label in EMBEDDED {
                    each_node(tx, label, |node| {
                        if node
                            .properties
                            .get(EMBEDDING)
                            .is_some_and(|value| !value.is_null())
                        {
                            held.push(node.id);
                        }
                    })?;
                }
                Ok(held)
            })
            .await
            .map_err(|e| agent(&e))?;
        for chunk in held.chunks(EDGES_PER_WRITE) {
            let chunk = chunk.to_vec();
            self.db
                .write(move |tx| take_off(tx, &chunk))
                .await
                .map_err(|e| agent(&e))?;
        }
        Ok(held.len())
    }
}

/// Takes the vector off each node of `ids`.
pub(super) fn take_off(tx: &mut WriteTx<'_>, ids: &[u64]) -> Result<(), AletheiaDbError> {
    for id in ids {
        tx.update_node(*id, &patch(vec![(EMBEDDING, Value::Null)]))?;
    }
    Ok(())
}
