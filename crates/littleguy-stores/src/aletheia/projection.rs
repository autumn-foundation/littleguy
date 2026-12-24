//! A copy: a throwaway AletheiaDB that holds only the nodes of one call
//! (ADR `explore-through-a-copy`).
//!
//! Some engines of AletheiaDB read every node of the database, with no
//! filter, and take no node list. The database holds one owner, but it
//! keeps every ended version as a node, beside each kind and the entities.
//! So such an engine would read the whole history, and its cost would grow
//! with it. A copy holds only the nodes that the call asks for. The engine
//! runs on the copy, and the copy goes away when the call ends. Anything the engine writes lands in the copy, so it
//! never reaches the memory.
//!
//! A copy has rules of its own:
//!
//! - It holds at most the cap of its view. Past the cap the call is refused
//!   whole ([`littleguy_core::projection::admit`]). It is never cut short.
//! - It writes in chunks of at most [`CHUNK`] writes, since one commit of
//!   the engine holds at most about 1 000 entries. It checks the deadline
//!   between chunks.
//! - One copy is built at a time in the process, since a copy can take
//!   seconds of CPU and hundreds of megabytes.
//! - Its write-ahead log lives in `<store>.copies`, beside the store, and
//!   goes away with the copy. The open of the store sweeps that folder, so a
//!   killed daemon leaves nothing behind. A store in memory puts the log in
//!   a temporary folder.
//! - The ids of a copy start again at 1. [`Copy::real`] maps each one back
//!   to the id of the store, and an answer never shows an id of the copy.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use autumn_harvest_agent::{AgentError, ErrorKind};
use autumn_plugin_aletheiadb::aletheiadb::core::version::AnchorConfig;
use autumn_plugin_aletheiadb::aletheiadb::index::vector::{DistanceMetric, HnswConfig};
use autumn_plugin_aletheiadb::aletheiadb::{
    self, AletheiaDB, NodeId, PropertyMap, WalConfigBuilder, WriteOps,
};
use littleguy_core::projection::{CHUNK, admit, chunks};
use tokio::sync::Semaphore;

use super::AletheiaStores;
use super::graph::EMBEDDING;

/// How long one copy and the engine on it may take.
pub const COPY_TIME: Duration = Duration::from_secs(60);

/// One copy at a time in the process.
static BUILDS: Semaphore = Semaphore::const_new(1);

/// The number of the next copy, for the name of its folder.
static NEXT: AtomicU64 = AtomicU64::new(0);

/// A node to copy: its id in the store, its label and its properties.
#[derive(Debug, Clone)]
pub struct Row {
    /// The id of the node in the store.
    pub id: u64,
    /// The label of the node in the copy.
    pub label: String,
    /// The properties of the node in the copy. A raw property shares its
    /// text and its vector with the store, so a copy costs little.
    pub properties: PropertyMap,
}

/// An edge to copy, between two nodes of the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// The id of the source in the store.
    pub source: u64,
    /// The id of the target in the store.
    pub target: u64,
    /// The label of the edge.
    pub label: String,
}

/// A throwaway database that holds the rows of one call.
pub struct Copy {
    // The database goes first, so its log closes before the folder goes.
    db: AletheiaDB,
    real: HashMap<NodeId, u64>,
    copied: HashMap<u64, NodeId>,
    edges: usize,
    _dir: Option<Folder>,
}

impl std::fmt::Debug for Copy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Copy")
            .field("nodes", &self.real.len())
            .field("edges", &self.edges)
            .finish_non_exhaustive()
    }
}

impl Copy {
    /// The database of the copy, for an engine.
    #[must_use]
    pub const fn db(&self) -> &AletheiaDB {
        &self.db
    }

    /// The id in the store of the node `id` of the copy.
    #[must_use]
    pub fn real(&self, id: NodeId) -> Option<u64> {
        self.real.get(&id).copied()
    }

    /// The id in the copy of the node `id` of the store.
    #[must_use]
    pub fn copied(&self, id: u64) -> Option<NodeId> {
        self.copied.get(&id).copied()
    }

    /// The number of nodes in the copy.
    #[must_use]
    pub fn nodes(&self) -> usize {
        self.real.len()
    }

    /// The number of edges in the copy.
    #[must_use]
    pub const fn edges(&self) -> usize {
        self.edges
    }
}

/// The folder of one copy. It goes away with the copy.
struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        // A folder that cannot go stays until the next open sweeps it.
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Why a copy failed.
#[derive(Debug, thiserror::Error)]
pub enum CopyError {
    /// The copy would hold more nodes than its cap.
    #[error("this view would copy {len} nodes, more than its cap of {cap}")]
    TooBig {
        /// The nodes that the copy would hold.
        len: usize,
        /// The cap of the view.
        cap: usize,
    },
    /// The copy ran past its deadline.
    #[error("the copy took longer than {} seconds", COPY_TIME.as_secs())]
    Late,
    /// The engine failed on the copy.
    #[error("the engine failed on the copy: {0}")]
    Engine(aletheiadb::Error),
}

// The message holds the cause, so the error has no source.
impl From<aletheiadb::Error> for CopyError {
    fn from(error: aletheiadb::Error) -> Self {
        Self::Engine(error)
    }
}

impl CopyError {
    /// The error of the call, with the `hint` of its view: how to ask for
    /// less. A copy past its cap is refused before it starts, and the same
    /// call gets the same refusal. A deadline is the caller's to change
    /// too, so it is a `Tool` error.
    fn agent(&self, hint: &str) -> AgentError {
        match self {
            Self::TooBig { .. } => AgentError::new(ErrorKind::Refused, format!("{self}: {hint}")),
            Self::Late => AgentError::new(ErrorKind::Tool, format!("{self}: {hint}")),
            Self::Engine(_) => AgentError::new(ErrorKind::Unavailable, self.to_string()),
        }
    }
}

/// The folder of the copies of the store at `dir`: `<dir>.copies`.
#[must_use]
pub fn root(dir: &Path) -> PathBuf {
    let mut name = dir.file_name().unwrap_or_default().to_os_string();
    name.push(".copies");
    dir.with_file_name(name)
}

/// Removes the copies that a killed daemon left beside the store at `dir`.
///
/// # Errors
///
/// Returns the error of the file system when the folder does not go.
pub fn sweep(dir: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(root(dir)) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// A copy of `rows` and of each link of `links` between two of them, in
/// the folder `root`, or in a temporary folder when there is none.
///
/// # Errors
///
/// Returns [`CopyError::TooBig`] past `cap`, [`CopyError::Late`] past
/// `deadline`, and [`CopyError::Engine`] when the engine fails.
pub fn build(
    root: Option<&Path>,
    rows: Vec<Row>,
    links: &[Link],
    cap: usize,
    deadline: Instant,
) -> Result<Copy, CopyError> {
    build_with(root, rows, links, cap, deadline, None)
}

/// [`build`], with a cosine vector index of `index` numbers.
///
/// With a size in `index`, the copy indexes `embedding`. The index comes
/// before the first row, so each row joins it in the order of `rows`, and
/// the graph of the index is the same on each call. A vector of another
/// size fails the copy, so the view keeps only vectors of the size.
///
/// # Errors
///
/// As [`build`], and [`CopyError::Engine`] when the engine refuses the
/// index.
pub fn build_with(
    root: Option<&Path>,
    rows: Vec<Row>,
    links: &[Link],
    cap: usize,
    deadline: Instant,
    index: Option<usize>,
) -> Result<Copy, CopyError> {
    if !admit(rows.len(), cap) {
        return Err(CopyError::TooBig {
            len: rows.len(),
            cap,
        });
    }
    let (db, dir) = match root {
        Some(root) => {
            let dir = root.join(format!(
                "{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let wal = WalConfigBuilder::new().wal_dir(dir.join("wal")).build();
            let folder = Folder(dir);
            (
                AletheiaDB::with_full_config(AnchorConfig::default(), wal)?,
                Some(folder),
            )
        }
        None => (AletheiaDB::new()?, None),
    };
    if let Some(size) = index {
        db.enable_vector_index(EMBEDDING, HnswConfig::new(size, DistanceMetric::Cosine))?;
    }
    let mut copy = Copy {
        db,
        real: HashMap::with_capacity(rows.len()),
        copied: HashMap::with_capacity(rows.len()),
        edges: 0,
        _dir: dir,
    };
    let mut rows = rows.into_iter();
    for range in chunks(rows.len(), CHUNK) {
        if Instant::now() >= deadline {
            return Err(CopyError::Late);
        }
        let chunk: Vec<Row> = rows.by_ref().take(range.len()).collect();
        let made = copy.db.write(|tx| {
            chunk
                .into_iter()
                .map(|row| Ok((row.id, tx.create_node(&row.label, row.properties)?)))
                .collect::<Result<Vec<_>, aletheiadb::Error>>()
        })?;
        for (real, id) in made {
            copy.real.insert(id, real);
            copy.copied.insert(real, id);
        }
    }
    // A link to a node outside the copy has no place in it.
    let links: Vec<(NodeId, NodeId, &str)> = links
        .iter()
        .filter_map(|link| {
            Some((
                copy.copied(link.source)?,
                copy.copied(link.target)?,
                link.label.as_str(),
            ))
        })
        .collect();
    for range in chunks(links.len(), CHUNK) {
        if Instant::now() >= deadline {
            return Err(CopyError::Late);
        }
        let chunk = &links[range];
        copy.db.write(|tx| {
            for (source, target, label) in chunk {
                tx.create_edge(*source, *target, label, PropertyMap::new())?;
            }
            Ok::<_, aletheiadb::Error>(())
        })?;
        copy.edges += chunk.len();
    }
    Ok(copy)
}

impl AletheiaStores {
    /// Runs `run` on a copy of `rows` and `links`, and drops the copy. The
    /// copy waits for any other copy of the process, and builds on a thread
    /// of its own. A refusal or a late copy names `hint`: how to ask the
    /// view for less.
    ///
    /// # Errors
    ///
    /// Returns a `Refused` error past `cap`, a `Tool` error past
    /// [`COPY_TIME`] or when the engine panics, and an `Unavailable` error
    /// when the engine fails.
    pub(super) async fn with_copy<T, F>(
        &self,
        rows: Vec<Row>,
        links: Vec<Link>,
        cap: usize,
        hint: &'static str,
        run: F,
    ) -> Result<T, AgentError>
    where
        T: Send + 'static,
        F: FnOnce(&Copy) -> Result<T, aletheiadb::Error> + Send + 'static,
    {
        self.with_indexed_copy(rows, links, cap, hint, None, run)
            .await
    }

    /// [`Self::with_copy`], with a cosine vector index of `index` numbers
    /// on the copy when `index` names a size ([`build_with`]).
    ///
    /// # Errors
    ///
    /// As [`Self::with_copy`].
    pub(super) async fn with_indexed_copy<T, F>(
        &self,
        rows: Vec<Row>,
        links: Vec<Link>,
        cap: usize,
        hint: &'static str,
        index: Option<usize>,
        run: F,
    ) -> Result<T, AgentError>
    where
        T: Send + 'static,
        F: FnOnce(&Copy) -> Result<T, aletheiadb::Error> + Send + 'static,
    {
        // A copy past its cap is refused before it waits for another.
        if !admit(rows.len(), cap) {
            return Err(CopyError::TooBig {
                len: rows.len(),
                cap,
            }
            .agent(hint));
        }
        let permit = BUILDS.acquire().await.map_err(|_| {
            AgentError::new(ErrorKind::Unavailable, "the copies of the store are closed")
        })?;
        let root = self.dir.as_deref().map(root);
        let deadline = Instant::now() + COPY_TIME;
        let ran = tokio::task::spawn_blocking(move || {
            // The permit goes with the thread, so a caller that stops
            // waiting does not let a second copy start beside this one.
            let _permit = permit;
            let copy = build_with(root.as_deref(), rows, &links, cap, deadline, index)?;
            if Instant::now() >= deadline {
                return Err(CopyError::Late);
            }
            Ok(run(&copy)?)
        })
        .await
        .map_err(|error| {
            // A panic of the engine is a bug of the engine. The same call
            // panics again, so a retry does not help.
            AgentError::new(
                ErrorKind::Tool,
                format!("the engine stopped on the copy: {error}"),
            )
        })?;
        ran.map_err(|error| error.agent(hint))
    }
}

#[cfg(test)]
mod tests;
