//! The AletheiaDB memory of the owner on its own fleet (ADR
//! `aletheiadb-memory-is-durable`). Feature `durability` with `aletheia`.
//!
//! The memory directory is a database of `AletheiaDbEngine`, the engine of
//! the AletheiaDB plugin: `<root>/memory/<owner>.aletheia/`. Its `data/`
//! is the AletheiaDB data directory. The fleet core ships a generation of
//! its last backup every `rpo_secs` and at close. A memory that did not
//! change takes no new backup ([`MemoryEngine`]). A missing directory comes
//! back from its newest generation before it opens.
//!
//! The fleet ships on the destination of the tenant. [`MemoryKeys`] puts
//! each generation under `<tenant key>/memory`, so the replica of the
//! memory sits beside the tenant and its runtime. The fleet installs the
//! slot ownership of the tenant fleet, so one claim covers both.

mod engine;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use autumn_plugin_aletheiadb::fleet::AletheiaDbEngine;
use autumn_plugin_aletheiadb::{AletheiaDb, AletheiaDbConfig};
use autumn_web::config::DatabaseFleetConfig;
use autumn_web::db::fleet::{DatabaseFleet, FleetDatabase};
use autumn_web::db::fleet_replication::FleetReplication;
use autumn_web::fleet_layout::FleetDbKey;
use autumn_web::replication::{DestinationError, ReplicaDestination};
use autumn_web::time::{ClockSource, SystemClock};
use littleguy_core::{DurabilityConfig, OwnerName};

use engine::MemoryEngine;

use super::{ENGINE_TENANTS, FINAL_FLUSH, LAG_ALERT, replication_settings, root_of};

/// The folder of the memory fleet in the root of the tenant.
pub const MEMORY_DIR: &str = "memory";

/// The path of a memory directory in the memory fleet.
const MEMORY_PATH: &str = "{tenant}.aletheia";

/// The part of a tenant key that holds its memory.
const MEMORY_PART: &str = "memory";

/// The AletheiaDB data directory in a memory directory, as the engine
/// names it.
pub const DATA_DIR: &str = autumn_plugin_aletheiadb::fleet::DATA_DIR;

/// The memory directory of `owner` under `config`, with `db` the database
/// of the owner: `<root>/memory/<owner>.aletheia`.
#[must_use]
pub fn memory_path(config: &DurabilityConfig, db: &Path, owner: &OwnerName) -> PathBuf {
    root_of(config, db)
        .join(MEMORY_DIR)
        .join(format!("{owner}.aletheia"))
}

/// Whether the memory directory `dir` holds a memory: its data directory,
/// or a backup that the next open restores, as the engine sees it.
#[must_use]
pub fn memory_exists(dir: &Path) -> bool {
    dir.join(DATA_DIR).is_dir()
        || dir
            .join(autumn_plugin_aletheiadb::fleet::SNAPSHOT_FILE)
            .is_file()
}

/// Forgets the WAL position of the last backup of the memory directory
/// `dir`. A move to new embeddings writes a new data directory, so its WAL
/// position says nothing about the old backup. The next ship then takes a
/// new backup.
///
/// # Errors
///
/// Returns an error when the file is there and does not go.
pub fn forget_backup(dir: &Path) -> Result<()> {
    let path = dir.join(autumn_plugin_aletheiadb::fleet::SNAPSHOT_LSN_FILE);
    match std::fs::remove_file(&path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(error).with_context(|| format!("removing {}", path.display()))
        }
        _ => Ok(()),
    }
}

/// The open memory fleet of the owner.
pub(super) struct MemoryFleet {
    fleet: DatabaseFleet<MemoryEngine>,
    replication: Arc<FleetReplication>,
    shipper: Option<std::thread::JoinHandle<()>>,
    key: FleetDbKey,
    /// The open memory. It is `None` while it is closed.
    open: Option<FleetDatabase<MemoryEngine>>,
}

impl MemoryFleet {
    /// Builds the fleet in `<root>/memory`, with the engine settings
    /// `template`. It ships on `destination` and takes the slot ownership
    /// of `tenants`.
    pub(super) fn build(
        config: &DurabilityConfig,
        root: &Path,
        owner: &OwnerName,
        mut template: AletheiaDbConfig,
        destination: &Arc<dyn ReplicaDestination>,
        tenants: &DatabaseFleet,
    ) -> Result<Self> {
        let root = root.join(MEMORY_DIR);
        // Only littleguy fills this folder, so no other user reads it.
        crate::paths::private_folder(&root)?;
        crate::paths::close_folder(&root)?;
        // MemoryEngine checks the restored index before filling it.
        template.auto_vector_index = false;
        let engine =
            MemoryEngine::new(AletheiaDbEngine::new(template).ship_every(ship_every(config)));
        let fleet = DatabaseFleet::with_engine(&fleet_config(&root)?, engine).map_err(|error| {
            anyhow!(
                "the memory folder {} does not open: {error}",
                root.display()
            )
        })?;
        let clock: Arc<dyn ClockSource> = Arc::new(SystemClock);
        let replication = Arc::new(
            FleetReplication::new(
                Arc::new(MemoryKeys::new(Arc::clone(destination), &config.prefix)),
                replication_settings(config, &root),
                LAG_ALERT,
                config.restore_missing,
                clock,
            )
            .with_final_flush(FINAL_FLUSH),
        );
        fleet
            .install_replication(Arc::clone(&replication))
            .map_err(|_| anyhow!("the memory folder replicates already"))?;
        // The tenant fleet claimed the slots and renews them. The memory
        // reads the same claim, so it opens and ships under its epoch.
        if let Some(ownership) = tenants.ownership() {
            fleet
                .install_ownership(Arc::clone(ownership))
                .map_err(|error| anyhow!("the memory folder takes no claim: {error}"))?;
        }
        let key = fleet
            .key_for_name(&format!("tenant:{owner}"))
            .map_err(|error| anyhow!("owner `{owner}` has no memory key: {error}"))?;
        let shipper = replication
            .spawn_loop()
            .context("starting the replication of the memory")?;
        #[cfg(feature = "otel")]
        super::freshness::watch(super::MEMORY, &replication);
        super::ship_hold::watch(&replication);
        Ok(Self {
            fleet,
            replication,
            shipper: Some(shipper),
            key,
            open: None,
        })
    }

    /// The memory directory of the owner.
    pub(super) fn path(&self) -> PathBuf {
        self.fleet.path_of(&self.key)
    }

    /// Opens the memory. A missing directory comes back from the replica
    /// first, when the config asks.
    pub(super) async fn open(&mut self) -> Result<AletheiaDb> {
        if self.open.is_some() {
            bail!("the memory of {} is open already", self.key);
        }
        let database = self
            .fleet
            .open(&self.key)
            .await
            .map_err(|error| anyhow!("opening {} failed: {error}", self.path().display()))?;
        let db = database.handle().clone();
        self.open = Some(database);
        Ok(db)
    }

    /// Closes the memory, which ships its last generation.
    pub(super) async fn close_memory(&mut self) {
        // The lease goes first, or the close waits for it.
        drop(self.open.take());
        self.fleet.close(&self.key).await;
    }

    /// Closes the memory and stops the replication. The last generation
    /// gets more tries until `left` ends.
    ///
    /// It returns the closed fleet. The fleet shares the slot ownership of
    /// the tenant fleet, so it must cast its release vote once the renew
    /// loop stops (autumn-web #3826). Without the vote, the slots lapse
    /// instead of being released.
    pub(super) async fn close(mut self, left: Duration) -> DatabaseFleet<MemoryEngine> {
        self.replication.set_shutdown_deadline_in(left);
        drop(self.open.take());
        self.fleet.close_all().await;
        let replication = Arc::clone(&self.replication);
        let unshipped = tokio::task::spawn_blocking(move || replication.flush_closing(left)).await;
        match unshipped {
            Ok(names) if names.is_empty() => {}
            Ok(names) => tracing::error!(?names, "the last writes of the memory did not ship"),
            Err(error) => tracing::error!(%error, "the final flush of the memory did not run"),
        }
        self.replication.stop();
        if let Some(shipper) = self.shipper.take() {
            let _ = tokio::task::spawn_blocking(move || shipper.join()).await;
        }
        self.fleet
    }
}

/// How often a changed memory ships: every `rpo_secs`.
fn ship_every(config: &DurabilityConfig) -> Duration {
    Duration::from_secs(config.rpo_secs.max(1))
}

/// The settings of the memory fleet in `root`: tenant mode, a directory
/// for each owner, and no close while idle.
fn fleet_config(root: &Path) -> Result<DatabaseFleetConfig> {
    let root = root
        .to_str()
        .with_context(|| format!("the memory folder {} is not UTF-8", root.display()))?;
    serde_json::from_value(serde_json::json!({
        "mode": "tenant",
        "root": root,
        "path": MEMORY_PATH,
        "create_on_demand": true,
        "idle_close_secs": 0,
    }))
    .context("the settings of the memory folder")
}

/// A replica destination that puts the memory of each tenant under its
/// tenant key.
///
/// The engine writes the memory of a tenant under
/// `<prefix>/fleet/tenant/<owner>/`, the key of the tenant itself. This
/// destination writes it under `<prefix>/fleet/tenant/<owner>/memory/` of
/// `inner`, and gives the engine key back in each list. A key of `inner`
/// under a tenant and outside its memory is no key of the memory, so a
/// list leaves it out. Every other key stays as it is.
pub struct MemoryKeys {
    inner: Arc<dyn ReplicaDestination>,
    /// `<prefix>/fleet/tenant/`.
    tenants: String,
}

impl MemoryKeys {
    /// The memory keys of `inner` under `prefix`.
    #[must_use]
    pub fn new(inner: Arc<dyn ReplicaDestination>, prefix: &str) -> Self {
        Self {
            inner,
            tenants: format!("{prefix}/{ENGINE_TENANTS}"),
        }
    }

    /// The key in `inner` of the engine key `key`.
    fn to_inner(&self, key: &str) -> String {
        match key.strip_prefix(self.tenants.as_str()) {
            // A key above the tenants keeps its place.
            None | Some("") => key.to_owned(),
            Some(rest) => match rest.split_once('/') {
                Some((owner, tail)) => format!("{}{owner}/{MEMORY_PART}/{tail}", self.tenants),
                None => format!("{}{rest}/{MEMORY_PART}", self.tenants),
            },
        }
    }

    /// The engine key of the key `key` in `inner`, or `None` when it is a
    /// key of the tenant outside its memory.
    fn to_engine(&self, key: &str) -> Option<String> {
        let Some(rest) = key.strip_prefix(self.tenants.as_str()) else {
            return Some(key.to_owned());
        };
        let (owner, tail) = rest.split_once('/')?;
        if tail == MEMORY_PART {
            return Some(format!("{}{owner}", self.tenants));
        }
        let tail = tail.strip_prefix(MEMORY_PART)?.strip_prefix('/')?;
        Some(format!("{}{owner}/{tail}", self.tenants))
    }
}

// Each call holds the Sprite once it runs for a second (issue #289). The
// replication loop of autumn-web ships on its own thread, and a pause in
// the middle of an upload cut it, which left a `snapshot.backup.tmp` file.
impl ReplicaDestination for MemoryKeys {
    fn describe(&self) -> String {
        self.inner.describe()
    }

    fn put(&self, key: &str, body: &[u8]) -> Result<(), DestinationError> {
        let _busy = littleguy_core::sprite_hold::busy_soon();
        self.inner.put(&self.to_inner(key), body)
    }

    fn put_file(&self, key: &str, path: &Path) -> Result<(), DestinationError> {
        let _busy = littleguy_core::sprite_hold::busy_soon();
        self.inner.put_file(&self.to_inner(key), path)
    }

    fn get(&self, key: &str) -> Result<Vec<u8>, DestinationError> {
        let _busy = littleguy_core::sprite_hold::busy_soon();
        self.inner.get(&self.to_inner(key))
    }

    fn get_to_file(&self, key: &str, path: &Path) -> Result<(), DestinationError> {
        let _busy = littleguy_core::sprite_hold::busy_soon();
        self.inner.get_to_file(&self.to_inner(key), path)
    }

    fn list(&self, prefix: &str) -> Result<Vec<String>, DestinationError> {
        let _busy = littleguy_core::sprite_hold::busy_soon();
        Ok(self
            .inner
            .list(&self.to_inner(prefix))?
            .iter()
            .filter_map(|key| self.to_engine(key))
            .filter(|key| key.starts_with(prefix))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect())
    }

    fn delete(&self, key: &str) -> Result<(), DestinationError> {
        let _busy = littleguy_core::sprite_hold::busy_soon();
        self.inner.delete(&self.to_inner(key))
    }
}

#[cfg(test)]
pub(super) mod tests;
