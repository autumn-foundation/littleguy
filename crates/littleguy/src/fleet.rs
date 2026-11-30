//! The tenant databases of a host, on the autumn-web `DatabaseFleet`
//! (ADR 0017, ADR 0048). Feature `fleet`.
//!
//! Each owner has a tenant: `<root>/<owner>.db` holds the memory, the
//! episode log and the approvals. The fleet replication ships the WAL of
//! each file to the replica, and it is the one checkpointer of the file. So
//! the stores open a short connection per call with the checkpoint off
//! (`SqliteStores::open_shared`).
//!
//! The runtime of an owner is `<root>/<owner>.harvest.db`, the file name of
//! `HarvestPlugin::sqlite_per_tenant`. It does not ship yet
//! (autumn-harvest #2649).
//!
//! A new volume has no tenant file. With `restore_missing`, the file comes
//! back from the replica before the fleet opens it. The F1 replica key is
//! the fallback. Nothing fences another host yet, so only one host may
//! serve an owner (F5).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use autumn_web::config::{DatabaseFleetConfig, ReplicationConfig, ReplicationS3Config};
use autumn_web::db::fleet::{DatabaseFleet, FleetDatabase};
use autumn_web::db::fleet_replication::{FleetReplication, replica_root};
use autumn_web::replication::restore::restore;
use autumn_web::replication::{ReplicaDestination, ReplicationSettings, RestoreError};
use autumn_web::sharding::ShardLease;
use autumn_web::time::{ClockSource, SystemClock};
use littleguy_core::tenant_name::is_tenant_name;
use littleguy_core::{FleetConfig, OwnerName, Replica};
use littleguy_stores::SqliteStores;

/// The directory of the tenant databases when the config names none,
/// beside the database.
pub const FLEET_DIR: &str = "fleet";

/// The base of the replica keys. A tenant ships under
/// `littleguy/fleet/tenant/<owner>`.
const REPLICA_BASE: &str = "littleguy";

/// The key prefix of each F1 replica. The owner name follows it.
const F1_PREFIX: &str = "littleguy/tenants";

/// The path of each tenant database in the fleet root. F1 used it too.
const TENANT_PATH: &str = "{tenant}.db";

/// How long the close of a tenant may ship its last frames.
const FINAL_FLUSH: Duration = Duration::from_secs(30);

/// The lag at which the fleet replication reports itself down.
const LAG_ALERT: Duration = Duration::from_secs(300);

/// The open tenant database of one owner.
pub struct Tenant {
    owner: OwnerName,
    path: PathBuf,
    runtime: PathBuf,
    /// Holds the database open while its daemon runs.
    _lease: ShardLease,
}

impl std::fmt::Debug for Tenant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tenant")
            .field("owner", &self.owner)
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl Tenant {
    /// The owner of the tenant.
    #[must_use]
    pub const fn owner(&self) -> &OwnerName {
        &self.owner
    }

    /// The tenant database: `<root>/<owner>.db`.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The runtime file: `<root>/<owner>.harvest.db`.
    #[must_use]
    pub fn runtime(&self) -> &Path {
        &self.runtime
    }
}

/// The fleet of a host: one tenant per owner, and the thread that ships
/// them.
pub struct Fleet {
    databases: DatabaseFleet,
    replication: Arc<FleetReplication>,
    shipper: Option<std::thread::JoinHandle<()>>,
    tenants: Vec<Tenant>,
}

impl std::fmt::Debug for Fleet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Fleet")
            .field("root", &self.databases.root())
            .field("tenants", &self.tenants)
            .finish_non_exhaustive()
    }
}

impl Fleet {
    /// Opens a tenant for each of `owners`. The fleet lives in
    /// `config.root`, or in `fleet` beside `db`.
    ///
    /// # Errors
    ///
    /// Returns an error when an owner name is no tenant name or comes twice,
    /// the replica is not usable, for example a missing key variable, or a
    /// file does not restore or open.
    pub async fn open(config: &FleetConfig, db: &Path, owners: &[OwnerName]) -> Result<Self> {
        for (index, owner) in owners.iter().enumerate() {
            let name = owner.as_str();
            if !is_tenant_name(name) {
                bail!(
                    "owner `{name}` is not a tenant name: use lowercase letters, digits, `-` and `_`"
                );
            }
            if owners[..index].contains(owner) {
                bail!("two tenants have the owner `{name}`");
            }
        }
        let root = root_of(config, db);
        std::fs::create_dir_all(&root)
            .with_context(|| format!("creating the fleet {}", root.display()))?;
        let fleet = DatabaseFleet::builder(fleet_config(&root)?)
            .build()
            .map_err(|error| anyhow!("the fleet in {} does not open: {error}", root.display()))?;
        let settings = replication_config(config);
        // The S3 destination uses a blocking client, so it starts off the
        // async threads.
        let destination = tokio::task::spawn_blocking(move || {
            autumn_web::replication::build_destination(&settings, None)
                .map_err(|error| anyhow!("the fleet replica is not usable: {error}"))
        })
        .await
        .context("building the fleet replica")??;
        let clock: Arc<dyn ClockSource> = Arc::new(SystemClock);
        let replication = Arc::new(
            FleetReplication::new(
                Arc::clone(&destination),
                replication_settings(config, &root),
                LAG_ALERT,
                false,
                clock,
            )
            .with_final_flush(FINAL_FLUSH),
        );
        // The replication registers before the first open, so each file
        // opens with its checkpoint off.
        fleet
            .install_replication(Arc::clone(&replication))
            .map_err(|_| anyhow!("the fleet replicates already"))?;
        let shipper = replication
            .spawn_loop()
            .context("starting the fleet replication")?;
        let mut opened = Self {
            databases: fleet,
            replication,
            shipper: Some(shipper),
            tenants: Vec::new(),
        };
        for owner in owners {
            match opened
                .open_tenant(owner, config.restore_missing, &destination)
                .await
            {
                Ok(tenant) => opened.tenants.push(tenant),
                Err(error) => {
                    opened.close().await;
                    return Err(error);
                }
            }
        }
        Ok(opened)
    }

    /// Restores the file of `owner` when it is missing, opens it, and gives
    /// it the tables of the stores.
    async fn open_tenant(
        &self,
        owner: &OwnerName,
        restore_missing: bool,
        destination: &Arc<dyn ReplicaDestination>,
    ) -> Result<Tenant> {
        let key = self
            .databases
            .key_for_name(&format!("tenant:{owner}"))
            .map_err(|error| anyhow!("owner `{owner}` has no tenant key: {error}"))?;
        let path = self.databases.path_of(&key);
        if restore_missing && !path.exists() {
            let roots = [
                replica_root(REPLICA_BASE, &key),
                format!("{F1_PREFIX}/{owner}"),
            ];
            let (file, destination) = (path.clone(), Arc::clone(destination));
            let from =
                tokio::task::spawn_blocking(move || restore_first(&destination, &roots, &file))
                    .await
                    .context("restoring the tenant database")??;
            if let Some(root) = from {
                tracing::info!(path = %path.display(), %root, "the tenant database came back from the replica");
            }
        }
        // The open registers the file with the replication. Its connection
        // holds the WAL open from now on, so no close of a store is the
        // last one.
        let database: FleetDatabase = self
            .databases
            .open(&key)
            .await
            .map_err(|error| anyhow!("opening {} failed: {error}", path.display()))?;
        let lease = database.lease();
        let file = path.clone();
        tokio::task::spawn_blocking(move || SqliteStores::create_shared(&file))
            .await
            .context("preparing the tenant database")?
            .with_context(|| format!("preparing {}", path.display()))?;
        tracing::info!(path = %path.display(), "the tenant database is open");
        Ok(Tenant {
            owner: owner.clone(),
            runtime: runtime_of(&path),
            path,
            _lease: lease,
        })
    }

    /// The tenant of `owner`, if this fleet holds one.
    #[must_use]
    pub fn tenant(&self, owner: &OwnerName) -> Option<&Tenant> {
        self.tenants.iter().find(|tenant| tenant.owner() == owner)
    }

    /// The directory of the fleet.
    #[must_use]
    pub fn root(&self) -> &Path {
        self.databases.root()
    }

    /// Closes each tenant. Each close ships the last frames. Then the
    /// replication stops.
    pub async fn close(mut self) {
        // The leases go first, or the close waits for them.
        let tenants = std::mem::take(&mut self.tenants);
        drop(tenants);
        self.databases.close_all().await;
        self.replication.stop();
        if let Some(shipper) = self.shipper.take() {
            let _ = tokio::task::spawn_blocking(move || shipper.join()).await;
        }
    }
}

/// Restores `file` from the first of `roots` that holds a replica. Returns
/// that root, or `None` when no root holds one.
fn restore_first(
    destination: &Arc<dyn ReplicaDestination>,
    roots: &[String],
    file: &Path,
) -> Result<Option<String>> {
    for root in roots {
        match restore(destination.as_ref(), root, None, file) {
            Ok(_) => return Ok(Some(root.clone())),
            Err(RestoreError::NoReplica { .. }) => {}
            Err(error) => bail!("restoring {} from {root} failed: {error}", file.display()),
        }
    }
    Ok(None)
}

/// The runtime file beside the tenant database `path`: `acme.db` gives
/// `acme.harvest.db`, as `HarvestPlugin::sqlite_per_tenant` names it.
#[must_use]
pub fn runtime_of(path: &Path) -> PathBuf {
    path.with_extension("harvest.db")
}

/// Moves the runtime at `old`, such as `lg.db`, to `new`, once. Returns
/// whether it moved.
///
/// It opens the runtime at `old` first. That takes its lock, so a daemon
/// that runs on `old` stops the move. The close folds the WAL into the
/// file. A runtime at `new` wins: `old` then stays where it is.
///
/// # Errors
///
/// Returns an error when another daemon holds `old`, or a rename fails, as
/// across two file systems.
pub fn adopt_runtime(old: &Path, new: &Path) -> Result<bool> {
    if new.exists() {
        if old.exists() {
            tracing::warn!(
                old = %old.display(),
                new = %new.display(),
                "the runtime of the fleet runs; the old runtime stays unused"
            );
        }
        return Ok(false);
    }
    if !old.exists() {
        return Ok(false);
    }
    let held = autumn_harvest_sqlite::SqliteRuntime::open(old)
        .with_context(|| format!("opening {} to move it", old.display()))?;
    drop(held);
    if let Some(parent) = new.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    // The sidecars move first. A crash between two renames then leaves the
    // main file in place, and the next start moves it.
    for suffix in ["-wal", "-shm"] {
        let from = with_suffix(old, suffix);
        if from.exists() {
            let to = with_suffix(new, suffix);
            std::fs::rename(&from, &to)
                .with_context(|| format!("moving {} to {}", from.display(), to.display()))?;
        }
    }
    std::fs::rename(old, new)
        .with_context(|| format!("moving {} to {}", old.display(), new.display()))?;
    tracing::info!(old = %old.display(), new = %new.display(), "the runtime moved into the fleet");
    Ok(true)
}

/// `path` with `suffix` after its file name.
fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// The directory of the tenant databases.
fn root_of(config: &FleetConfig, db: &Path) -> PathBuf {
    config.root.clone().unwrap_or_else(|| {
        db.parent()
            .unwrap_or_else(|| Path::new("."))
            .join(FLEET_DIR)
    })
}

/// The settings of the `DatabaseFleet` in `root`: tenant mode, the F1 path,
/// no close while idle, and no migration of littleguy files.
fn fleet_config(root: &Path) -> Result<DatabaseFleetConfig> {
    let root = root
        .to_str()
        .with_context(|| format!("the fleet root {} is not UTF-8", root.display()))?;
    serde_json::from_value(serde_json::json!({
        "mode": "tenant",
        "root": root,
        "path": TENANT_PATH,
        "create_on_demand": true,
        "idle_close_secs": 0,
    }))
    .context("the fleet settings")
}

/// The `[replication]` settings of autumn-web for `config`. Only the
/// destination is read from them.
fn replication_config(config: &FleetConfig) -> ReplicationConfig {
    let mut settings = ReplicationConfig {
        enabled: true,
        rpo_secs: config.rpo_secs,
        prefix: Some(String::from(REPLICA_BASE)),
        ..ReplicationConfig::default()
    };
    match &config.replica {
        Replica::Path(path) => settings.path = Some(path.display().to_string()),
        Replica::S3(s3) => {
            settings.s3 = Some(ReplicationS3Config {
                bucket: Some(s3.bucket.clone()),
                region: s3.region.clone(),
                endpoint: s3.endpoint.clone(),
                access_key_id_env: Some(s3.access_key_id_env.clone()),
                secret_access_key_env: Some(s3.secret_access_key_env.clone()),
                force_path_style: s3.force_path_style,
            });
        }
    }
    settings
}

/// The settings of the fleet replication. Each database replaces the path.
/// The RPO is `rpo_secs`, so the loop ships every half of it.
fn replication_settings(config: &FleetConfig, root: &Path) -> ReplicationSettings {
    let defaults = replication_config(config);
    ReplicationSettings {
        database_path: root.to_path_buf(),
        root: String::from(REPLICA_BASE),
        sync_interval: defaults.sync_interval(),
        snapshot_interval: Duration::from_secs(defaults.snapshot_interval_secs.max(1)),
        max_wal_bytes: defaults.max_wal_bytes,
        retention: Duration::from_secs(defaults.retention_hours.max(1).saturating_mul(3600)),
        verify_interval: defaults.verify_interval(),
    }
}

#[cfg(test)]
mod tests;
