//! The owner's view of the memory store (ADR `memory-health`).
//!
//! Three owner requests read the AletheiaDB store of the memory: its
//! health, the newest nodes of a label, and one node with its versions and
//! edges. Each one only reads. A page of zerg asks through the owner hook,
//! so the owner never needs a shell on the Sprite.
//!
//! [`sample_forever`] writes the counts to the SQLite store once at the
//! start and then each [`SAMPLE_EVERY`], so the health shows how the
//! memory grew. A paused Sprite runs no task. The first tick after a
//! resume takes the sample that is due. Each sample also saves the
//! indexes of AletheiaDB, so a start after a stop with no clean close
//! replays at most an hour of its log.

#[cfg(feature = "aletheia")]
use std::sync::Arc;
use std::time::Duration;

#[cfg(feature = "aletheia")]
use littleguy_stores::SqliteStores;

use crate::protocol::{Request, Response};

/// The time between two samples of the counts.
#[cfg(feature = "aletheia")]
pub const SAMPLE_EVERY: Duration = Duration::from_hours(1);

/// The samples that the health shows: 30 days of one an hour.
#[cfg(feature = "aletheia")]
pub const SHOWN_SAMPLES: u32 = 720;

/// The nodes of a browse when the request names no limit.
#[cfg(feature = "aletheia")]
pub const DEFAULT_BROWSE: u64 = 50;

/// `micros` as a short duration.
fn took(micros: u64) -> String {
    match micros {
        u64::MAX => String::from("longer"),
        0..1_000 => format!("{micros} µs"),
        1_000..1_000_000 => format!("{} ms", micros / 1_000),
        _ => format!("{:.1} s", Duration::from_micros(micros).as_secs_f64()),
    }
}

/// `bytes` in a unit that reads well.
#[must_use]
pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
    if bytes < 1_024 {
        return format!("{bytes} B");
    }
    let mut value = bytes;
    let mut unit = 0;
    while value >= 1_024 * 1_024 && unit + 1 < UNITS.len() {
        value /= 1_024;
        unit += 1;
    }
    // Tenths in integers: the value is below 2^35 here, so ten times it fits.
    let tenths = value * 10 / 1_024;
    format!("{}.{} {}", tenths / 10, tenths % 10, UNITS[unit])
}

/// The history line of `lg memory`. Counts that the engine miscounted
/// (issue #228) are named as such, never shown as if they were right.
fn history_line(versions: &littleguy_stores::memory_health::Versions) -> String {
    if !versions.miscounted {
        return format!(
            "history: {} node versions, {} edge versions ({} whole, {} deltas)\n",
            versions.node_versions, versions.edge_versions, versions.anchors, versions.deltas
        );
    }
    let counted = if versions.node_versions == 0 && versions.edge_versions == 0 {
        String::from("not counted")
    } else {
        format!(
            "{} node versions, {} edge versions",
            versions.node_versions, versions.edge_versions
        )
    };
    format!(
        "history: {counted}. The engine counted a replayed version two times (issue #228), \
         so the whole and delta counts are off. The memory still works\n"
    )
}

/// The health as text, for `lg memory`.
#[must_use]
pub fn render(health: &littleguy_stores::memory_health::Health) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{} nodes, {} edges, {} vectors of {} dimensions ({})",
        health.nodes, health.edges, health.vectors, health.dimensions, health.embedder
    );
    for label in &health.labels {
        let _ = writeln!(out, "  {}: {}", label.label, label.nodes);
    }
    // Whether the graph grows (ADR `memory-is-an-entity-graph`).
    let _ = writeln!(
        out,
        "entity graph: {} entities, {} relations",
        health.entities, health.relations
    );
    out.push_str(&history_line(&health.versions));
    match &health.history {
        Some(history) => {
            let _ = writeln!(
                out,
                "temporal vector index: {} of {} snapshots",
                history.snapshots, history.max_snapshots
            );
        }
        None => out.push_str("temporal vector index: off\n"),
    }
    let _ = writeln!(
        out,
        "disk: {}{}",
        size(health.disk.bytes),
        if health.disk.backups.is_empty() {
            String::new()
        } else {
            format!(
                ", backups {}",
                size(health.disk.backups.iter().map(|b| b.bytes).sum())
            )
        }
    );
    let _ = writeln!(
        out,
        "wal: {}, {} appends since the open{}",
        health.wal.durability,
        health.wal.appends,
        if health.wal.healthy {
            ""
        } else {
            ", UNHEALTHY"
        }
    );
    let _ = writeln!(out, "open: {} ms", health.open_millis);
    let _ = writeln!(out, "{}", fill_line(&health.embedding));
    let held = &health.held;
    let _ = writeln!(
        out,
        "held writes, last 30 days: {} wait, {} kept, {} dropped, {} expired",
        held.waiting, held.kept, held.dropped, held.expired
    );
    for calls in &health.calls {
        let _ = writeln!(
            out,
            "{}: {} calls, {} errors, p50 {}, p95 {}, p99 {}",
            calls.kind,
            calls.calls,
            calls.errors,
            took(calls.p50_micros),
            took(calls.p95_micros),
            took(calls.p99_micros)
        );
    }
    if let Some(error) = &health.last_error {
        let _ = writeln!(out, "last error ({}): {}", error.kind, error.message);
    }
    out.trim_end().to_owned()
}

/// The state of the background fill of vectors, in one line.
#[must_use]
pub fn fill_line(fill: &littleguy_stores::memory_health::Fill) -> String {
    let state = if fill.running {
        format!("filling, {} of {} nodes", fill.done, fill.waiting)
    } else if fill.finished_ms.is_none() {
        String::from("no pass yet")
    } else if fill.done + fill.skipped < fill.waiting {
        format!("{} of {} nodes, then stopped", fill.done, fill.waiting)
    } else {
        format!("done, {} nodes in the last pass", fill.done)
    };
    let refused = match (fill.skipped, &fill.skip_error) {
        (0, _) => String::new(),
        (count, Some(error)) => format!("; the embedder refused {count} ({error})"),
        (count, None) => format!("; the embedder refused {count}"),
    };
    fill.last_error.as_ref().map_or_else(
        || format!("vector fill: {state}{refused}"),
        |error| format!("vector fill: {state}{refused} ({error})"),
    )
}

/// A browse as text, one node a line.
#[must_use]
pub fn render_nodes(label: &str, nodes: &[littleguy_stores::memory_health::MemoryNode]) -> String {
    if nodes.is_empty() {
        return format!("no current {label} node");
    }
    nodes
        .iter()
        .map(|node| {
            let text = node
                .properties
                .get("text")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let short: String = text.chars().take(100).collect();
            format!("{} {} {short}", node.id, node.label)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The answer when the memory does not live in AletheiaDB.
#[cfg(feature = "aletheia")]
fn off() -> Response {
    Response::Off {
        message: String::from(
            "the memory is not in AletheiaDB: set [memory] enabled = true and backend = \"aletheia\"",
        ),
    }
}

/// The answer while the memory store does not open: why, and what lg does.
#[cfg(feature = "aletheia")]
pub fn down_answer(why: &str) -> Response {
    Response::Error {
        message: format!(
            "the memory does not open: {why}. lg serves with the memory off and leaves the \
             directory untouched. A restart tries again."
        ),
    }
}

/// The answer to a memory read. `memory` is the AletheiaDB store, `down`
/// why it did not open, and `samples` the SQLite store that keeps the
/// hourly samples.
#[cfg(feature = "aletheia")]
pub async fn answer(
    memory: Option<&littleguy_stores::aletheia::AletheiaStores>,
    down: Option<&str>,
    samples: Option<&SqliteStores>,
    request: &Request,
) -> Response {
    let Some(memory) = memory else {
        return down.map_or_else(off, down_answer);
    };
    let failed = |error: autumn_harvest_agent::AgentError| Response::Error {
        message: error.to_string(),
    };
    match request {
        Request::MemoryHealth => match memory.health().await {
            Ok(mut health) => {
                if let Some(stores) = samples {
                    match stores.memory_samples(SHOWN_SAMPLES) {
                        Ok(kept) => health.samples = kept,
                        Err(error) => {
                            tracing::warn!(%error, "the memory samples do not read");
                        }
                    }
                    let since = jiff::Timestamp::now().as_millisecond()
                        - littleguy_stores::held::EXPIRE_DAYS * 86_400_000;
                    match stores.held_stats(since) {
                        Ok(held) => health.held = held,
                        Err(error) => tracing::warn!(%error, "the held counts do not read"),
                    }
                }
                Response::MemoryHealth {
                    health: Box::new(health),
                }
            }
            Err(error) => failed(error),
        },
        Request::MemoryNodes { label, limit } => {
            let limit = usize::try_from(limit.unwrap_or(DEFAULT_BROWSE)).unwrap_or(usize::MAX);
            match memory.browse(label, limit).await {
                Ok(nodes) => Response::MemoryNodes {
                    label: label.clone(),
                    nodes,
                },
                Err(error) => failed(error),
            }
        }
        Request::MemoryNode { id } => match memory.node_detail(*id).await {
            Ok(node) => Response::MemoryNode {
                node: node.map(Box::new),
            },
            Err(error) => failed(error),
        },
        _ => Response::Error {
            message: String::from("not a read of the memory"),
        },
    }
}

/// The answer to a memory read in a build without AletheiaDB.
#[cfg(not(feature = "aletheia"))]
pub fn answer(request: &Request) -> Response {
    let _ = request;
    Response::Off {
        message: crate::features::missing("the memory health", "aletheia"),
    }
}

/// Takes one sample of `memory` into `stores` when the last one is older
/// than [`SAMPLE_EVERY`]. Returns whether it took one.
///
/// # Errors
///
/// Returns an error when a store fails.
#[cfg(feature = "aletheia")]
pub async fn sample_if_due(
    memory: &littleguy_stores::aletheia::AletheiaStores,
    stores: &Arc<SqliteStores>,
    now_ms: i64,
) -> anyhow::Result<bool> {
    let every = i64::try_from(SAMPLE_EVERY.as_millis()).unwrap_or(i64::MAX);
    let last = off_the_runtime(stores, SqliteStores::last_memory_sample_ms).await?;
    if let Some(last) = last
        && now_ms.saturating_sub(last) < every
        && now_ms >= last
    {
        return Ok(false);
    }
    // The counts come first, with no SQLite connection held. Only the
    // INSERT holds the connection.
    let sample = memory.health().await?.sample(now_ms);
    off_the_runtime(stores, move |stores| stores.record_memory_sample(&sample)).await?;
    Ok(true)
}

/// Runs a blocking call of `stores` on the blocking pool. A stalled disk
/// then stalls that one thread, and no worker of the runtime.
#[cfg(feature = "aletheia")]
async fn off_the_runtime<T: Send + 'static>(
    stores: &Arc<SqliteStores>,
    call: impl FnOnce(&SqliteStores) -> Result<T, autumn_harvest_agent::AgentError> + Send + 'static,
) -> anyhow::Result<T> {
    let stores = Arc::clone(stores);
    Ok(tokio::task::spawn_blocking(move || call(&stores)).await??)
}

/// Takes a sample at the start, then each hour, for as long as the daemon
/// runs. A failed sample only logs.
#[cfg(feature = "aletheia")]
pub async fn sample_forever(
    memory: Arc<littleguy_stores::aletheia::AletheiaStores>,
    stores: Arc<SqliteStores>,
) {
    // A check every few minutes finds the due sample soon after a resume.
    let mut ticker = tokio::time::interval(Duration::from_mins(5));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        ticker.tick().await;
        let now_ms = jiff::Timestamp::now().as_millisecond();
        let sample = sample_if_due(&memory, &stores, now_ms);
        if let Err(error) = crate::sprite_task::while_busy(sample).await {
            tracing::warn!(error = %format!("{error:#}"), "the memory sample waits for the next tick");
        }
    }
}

#[cfg(test)]
#[cfg(feature = "aletheia")]
mod tests {
    use autumn_harvest_agent::memory::{EditKey, MemoryOp, MemoryScope, MemoryStore};
    use littleguy_core::embed::HashingEmbedder;
    use littleguy_stores::aletheia::AletheiaStores;

    use super::*;

    async fn memory() -> AletheiaStores {
        let memory = AletheiaStores::open_in_memory(Arc::new(HashingEmbedder::default()), 0)
            .await
            .unwrap();
        memory
            .apply(
                &MemoryScope::new("agent:assistant/mark"),
                MemoryOp::Add {
                    block: String::from("memory"),
                    text: String::from("Mark likes tea"),
                },
                &EditKey::new("k1"),
            )
            .await
            .unwrap();
        memory
    }

    #[tokio::test]
    async fn the_health_carries_the_samples() {
        let memory = memory().await;
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        assert!(sample_if_due(&memory, &stores, 1_000).await.unwrap());
        let Response::MemoryHealth { health } =
            answer(Some(&memory), None, Some(&stores), &Request::MemoryHealth).await
        else {
            panic!("not a health");
        };
        assert!(health.nodes >= 1);
        assert_eq!(health.samples.len(), 1);
        assert_eq!(health.samples[0].at_ms, 1_000);
        assert_eq!(health.samples[0].nodes, health.nodes);
    }

    #[tokio::test]
    async fn a_sample_waits_an_hour() {
        let memory = memory().await;
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        let hour = i64::try_from(SAMPLE_EVERY.as_millis()).unwrap();
        assert!(sample_if_due(&memory, &stores, 0).await.unwrap());
        assert!(!sample_if_due(&memory, &stores, hour - 1).await.unwrap());
        assert!(sample_if_due(&memory, &stores, hour).await.unwrap());
        // A clock that went back takes a sample, so a wrong clock never
        // stops the samples for good.
        assert!(sample_if_due(&memory, &stores, 5).await.unwrap());
        assert_eq!(stores.memory_samples(10).unwrap().len(), 3);
    }

    #[tokio::test]
    async fn a_browse_and_a_node_read_the_graph() {
        let memory = memory().await;
        let Response::MemoryNodes { label, nodes } = answer(
            Some(&memory),
            None,
            None,
            &Request::MemoryNodes {
                label: String::from("Fact"),
                limit: None,
            },
        )
        .await
        else {
            panic!("not a browse");
        };
        assert_eq!(label, "Fact");
        assert_eq!(nodes.len(), 1);
        let Response::MemoryNode { node: Some(node) } = answer(
            Some(&memory),
            None,
            None,
            &Request::MemoryNode { id: nodes[0].id },
        )
        .await
        else {
            panic!("not a node");
        };
        assert_eq!(node.node.id, nodes[0].id);
        let missing = answer(
            Some(&memory),
            None,
            None,
            &Request::MemoryNode { id: 1 << 40 },
        )
        .await;
        assert_eq!(missing, Response::MemoryNode { node: None });
    }

    #[tokio::test]
    async fn a_bad_label_is_an_error_and_no_store_is_off() {
        let memory = memory().await;
        let bad = answer(
            Some(&memory),
            None,
            None,
            &Request::MemoryNodes {
                label: String::from("Nope"),
                limit: Some(3),
            },
        )
        .await;
        assert!(matches!(bad, Response::Error { .. }), "{bad:?}");
        let off = answer(None, None, None, &Request::MemoryHealth).await;
        assert!(matches!(off, Response::Off { .. }), "{off:?}");
    }

    #[test]
    fn the_history_line_names_a_miscount() {
        use littleguy_stores::memory_health::Versions;
        let mut versions = Versions {
            node_versions: 73,
            edge_versions: 4,
            anchors: 58,
            deltas: 20,
            miscounted: false,
        };
        assert_eq!(
            history_line(&versions),
            "history: 73 node versions, 4 edge versions (58 whole, 20 deltas)\n"
        );
        // A release build of the engine counts the versions right, and the
        // anchors and the deltas one too many (issue #228).
        versions.miscounted = true;
        let line = history_line(&versions);
        assert!(
            line.starts_with("history: 73 node versions, 4 edge versions."),
            "{line}"
        );
        assert!(line.contains("issue #228"), "{line}");
        assert!(!line.contains("58 whole"), "{line}");
        // A debug build of the engine reads no counts at all.
        let line = history_line(&Versions {
            miscounted: true,
            ..Versions::default()
        });
        assert!(line.starts_with("history: not counted."), "{line}");
    }

    #[test]
    fn the_fill_line_says_what_the_fill_does() {
        use littleguy_stores::memory_health::Fill;
        let mut fill = Fill::default();
        assert_eq!(fill_line(&fill), "vector fill: no pass yet");
        fill.running = true;
        fill.waiting = 900;
        fill.done = 120;
        assert_eq!(fill_line(&fill), "vector fill: filling, 120 of 900 nodes");
        fill.running = false;
        fill.finished_ms = Some(1);
        fill.last_error = Some(String::from("rate limited"));
        assert_eq!(
            fill_line(&fill),
            "vector fill: 120 of 900 nodes, then stopped (rate limited)"
        );
        fill.done = 900;
        fill.last_error = None;
        assert_eq!(
            fill_line(&fill),
            "vector fill: done, 900 nodes in the last pass"
        );
        fill.done = 899;
        fill.skipped = 1;
        fill.skip_error = Some(String::from("answered 400: too long"));
        assert_eq!(
            fill_line(&fill),
            "vector fill: done, 899 nodes in the last pass; the embedder refused 1 \
             (answered 400: too long)"
        );
    }

    #[tokio::test]
    async fn a_memory_that_does_not_open_says_why() {
        let Response::Error { message } = answer(
            None,
            Some("a temporal rule was violated"),
            None,
            &Request::MemoryHealth,
        )
        .await
        else {
            panic!("not an error");
        };
        assert!(
            message.contains("a temporal rule was violated"),
            "{message}"
        );
        assert!(message.contains("memory off"), "{message}");
        assert!(matches!(
            answer(None, None, None, &Request::MemoryHealth).await,
            Response::Off { .. }
        ));
    }
}
