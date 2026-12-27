//! The mend of a looped history before an open (ADR
//! `a-looped-history-mends-at-open`).
//!
//! AletheiaDB keeps the versions of a node or an edge as a chain: each one
//! names the version before it. An old release could replay an update twice
//! after a crash. The second replay found the version as the head of its
//! own chain, so the version got itself as the version before it.
//!
//! The next open counts the versions back to the last full copy. On a
//! looped chain that count never ends, so the open never returns. It gives
//! no error, and the start of `lg serve` hangs for good. This module
//! breaks each loop in the file before the engine reads it.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};

use autumn_plugin_aletheiadb::aletheiadb::storage::index_persistence::formats::{
    EdgeVersionEntry, NodeVersionEntry, PersistedPropertyMap, PersistedVersionType,
};
use autumn_plugin_aletheiadb::aletheiadb::storage::index_persistence::graph::load_graph_index;
use autumn_plugin_aletheiadb::aletheiadb::storage::index_persistence::temporal::{
    load_temporal_index, save_temporal_index,
};

/// The file of the version history, from the directory of the store.
const HISTORY: [&str; 4] = ["indexes", "indexes", "temporal", "versions.idx"];

/// The file of the current nodes and edges, from the directory of the store.
const GRAPH: [&str; 4] = ["indexes", "indexes", "graph", "adjacency.idx"];

/// The name of the copy of a history before its mend.
const COPY: &str = "versions.idx.looped";

/// One version in a persisted history.
pub(super) trait Version {
    /// The id of the version.
    fn id(&self) -> u64;
    /// The id of its node or its edge.
    fn entity(&self) -> u64;
    /// Its place in time: when it was written, then its id.
    fn order(&self) -> (i64, u32, u64);
    /// The link to the version before it.
    fn prev(&mut self) -> &mut Option<u64>;
    /// The link to the version after it.
    fn next(&mut self) -> &mut Option<u64>;
    /// True when it holds only what changed since the version before it.
    fn is_delta(&self) -> bool;
    /// Makes it a full copy: of `all` when that is known, else of what it
    /// holds.
    fn fill(&mut self, all: Option<PersistedPropertyMap>);
}

macro_rules! version {
    ($entry:ty, $entity:ident) => {
        impl Version for $entry {
            fn id(&self) -> u64 {
                self.version_id
            }
            fn entity(&self) -> u64 {
                self.$entity
            }
            fn order(&self) -> (i64, u32, u64) {
                (self.tx_time, self.tx_time_logical, self.version_id)
            }
            fn prev(&mut self) -> &mut Option<u64> {
                &mut self.prev_version
            }
            fn next(&mut self) -> &mut Option<u64> {
                &mut self.next_version
            }
            fn is_delta(&self) -> bool {
                matches!(self.version_type, PersistedVersionType::Delta { .. })
            }
            fn fill(&mut self, all: Option<PersistedPropertyMap>) {
                if let Some(all) = all {
                    self.properties = all;
                }
                self.version_type = PersistedVersionType::Anchor;
            }
        }
    };
}

version!(NodeVersionEntry, node_id);
version!(EdgeVersionEntry, edge_id);

/// For each version, the place of the version before it, when the history
/// holds that one.
fn links<V: Version>(versions: &mut [V]) -> Vec<Option<usize>> {
    let places: HashMap<u64, usize> = versions
        .iter()
        .enumerate()
        .map(|(at, version)| (version.id(), at))
        .collect();
    versions
        .iter_mut()
        .map(|version| (*version.prev()).and_then(|id| places.get(&id).copied()))
        .collect()
}

/// Each loop of `prev`, as the places on it. The walk visits each place
/// once.
fn loops(prev: &[Option<usize>]) -> Vec<Vec<usize>> {
    // The walk that first came to a place. Zero is none yet.
    let mut seen = vec![0_usize; prev.len()];
    let mut found = Vec::new();
    for start in 0..prev.len() {
        let walk = start + 1;
        let mut path = Vec::new();
        let mut at = Some(start);
        while let Some(here) = at {
            if seen[here] == walk {
                let from = path.iter().position(|&place| place == here).unwrap_or(0);
                found.push(path.split_off(from));
                break;
            }
            if seen[here] != 0 {
                break;
            }
            seen[here] = walk;
            path.push(here);
            at = prev[here];
        }
    }
    found
}

/// True when a walk back from `from` comes to `to`. The chains hold no loop
/// at this point.
fn reaches(prev: &[Option<usize>], from: usize, to: usize) -> bool {
    std::iter::successors(Some(from), |&at| prev[at]).any(|at| at == to)
}

/// Breaks each loop in `versions`, and gives the number of loops.
/// `current` gives the live version of an entity and all it holds.
///
/// The oldest version of a loop has the wrong link, because no version can
/// come after itself. It takes the version that names it as its next one,
/// or it becomes the first of its chain. The first of a chain must be a
/// full copy. The second write of the loop also cost the change that the
/// version held. So the live version becomes a full copy of what the graph
/// holds, and what the memory knows now stays exact.
pub(super) fn mend_versions<V: Version>(
    versions: &mut [V],
    current: impl Fn(u64) -> Option<(u64, PersistedPropertyMap)>,
) -> usize {
    let mut prev = links(versions);
    let found = loops(&prev);
    let mut starts = Vec::new();
    for places in &found {
        let Some(&first) = places.iter().min_by_key(|&&at| versions[at].order()) else {
            continue;
        };
        let id = versions[first].id();
        *versions[first].prev() = None;
        if let Some(wrong) = prev[first].take()
            && *versions[wrong].next() == Some(id)
        {
            *versions[wrong].next() = None;
        }
        starts.push(first);
    }
    let mut named: HashMap<u64, Vec<usize>> = HashMap::new();
    if !starts.is_empty() {
        for (at, version) in versions.iter_mut().enumerate() {
            if let Some(next) = *version.next() {
                named.entry(next).or_default().push(at);
            }
        }
    }
    for &first in &starts {
        let (id, entity) = (versions[first].id(), versions[first].entity());
        let before = named
            .get(&id)
            .into_iter()
            .flatten()
            .copied()
            .filter(|&at| versions[at].entity() == entity && !reaches(&prev, at, first))
            .max_by_key(|&at| versions[at].order());
        if let Some(before) = before {
            *versions[first].prev() = Some(versions[before].id());
            prev[first] = Some(before);
        } else if versions[first].is_delta() {
            versions[first].fill(None);
        }
    }
    let entities: HashSet<u64> = starts.iter().map(|&at| versions[at].entity()).collect();
    let live: HashMap<u64, PersistedPropertyMap> =
        entities.into_iter().filter_map(&current).collect();
    if !live.is_empty() {
        for version in versions.iter_mut() {
            if let Some(all) = live.get(&version.id()) {
                version.fill(Some(all.clone()));
            }
        }
    }
    found.len()
}

/// `dir` with each of `parts`.
fn under(dir: &Path, parts: &[&str]) -> PathBuf {
    parts
        .iter()
        .fold(dir.to_path_buf(), |at, part| at.join(part))
}

/// Breaks each loop in the history of the closed directory `dir`, and gives
/// the number of loops. The file as it was stays beside it, as
/// `versions.idx.looped`.
///
/// A history that does not read stays as it is: the open says why.
///
/// # Errors
///
/// Returns an error when a looped history does not save. The open must not
/// run then, because it does not end.
pub(super) fn mend(dir: &Path) -> io::Result<usize> {
    let path = under(dir, &HISTORY);
    if !path.exists() {
        return Ok(0);
    }
    let mut history = match load_temporal_index(&path) {
        Ok(history) => history,
        Err(error) => {
            tracing::debug!(%error, "the history of the memory does not read before the open");
            return Ok(0);
        }
    };
    let looped = !loops(&links(&mut history.node_versions)).is_empty()
        || !loops(&links(&mut history.edge_versions)).is_empty();
    if !looped {
        return Ok(0);
    }
    let (mut nodes, mut edges) = (HashMap::new(), HashMap::new());
    match load_graph_index(&under(dir, &GRAPH)) {
        Ok(graph) => {
            nodes.extend(
                graph
                    .nodes
                    .into_iter()
                    .map(|node| (node.id, (node.version_id, node.properties))),
            );
            edges.extend(
                graph
                    .edges
                    .into_iter()
                    .map(|edge| (edge.id, (edge.version_id, edge.properties))),
            );
        }
        // The engine then fills the graph from its log.
        Err(error) => tracing::warn!(%error, "the graph of the memory does not read"),
    }
    let found = mend_versions(&mut history.node_versions, |id| nodes.get(&id).cloned())
        + mend_versions(&mut history.edge_versions, |id| edges.get(&id).cloned());
    let copy = path.with_file_name(COPY);
    std::fs::copy(&path, &copy)?;
    save_temporal_index(&history, &path).map_err(io::Error::other)?;
    tracing::warn!(
        loops = found,
        copy = %copy.display(),
        "the history of the memory had versions that point back at themselves: lg mended them, because the memory never opens with them"
    );
    Ok(found)
}

/// [`mend`] on a blocking thread.
pub(super) async fn mend_blocking(dir: &Path) -> io::Result<usize> {
    let dir = dir.to_path_buf();
    tokio::task::spawn_blocking(move || mend(&dir))
        .await
        .map_err(io::Error::other)?
}
