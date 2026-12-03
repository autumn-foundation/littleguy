//! The tenant databases of a host, on the autumn-web `DatabaseFleet`
//! (ADR 0017, ADR 0048). Feature `fleet`.
//!
//! Each owner has a tenant: `<root>/<owner>.db` holds the memory, the
//! episode log, the approvals, the refine overlays and the OAuth
//! connections (ADR 0052). The fleet
//! replication ships the WAL of each file to the replica, and it is the one
//! checkpointer of the file. So the stores open a short connection per call
//! with the checkpoint off (`littleguy_stores::connect_shared`).
//!
//! The runtime of an owner is `<root>/<owner>.harvest.db`, the file name of
//! `HarvestPlugin::sqlite_per_tenant`. It does not ship yet
//! (autumn-harvest #2649).
//!
//! The fleet names the replica of a tenant `<base>/fleet/tenant/<owner>`.
//! [`F1Keys`] maps that key to the F1 key `littleguy/tenants/<owner>`, so
//! an F1 replica stays the replica of its owner.
//!
//! A new volume has no tenant file. With `restore_missing`, the file comes
//! back from the replica before the fleet opens it. Nothing fences another
//! host yet, so only one host may serve an owner (F5).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use autumn_web::config::{DatabaseFleetConfig, ReplicationConfig, ReplicationS3Config};
use autumn_web::db::fleet::{DatabaseFleet, FleetDatabase};
use autumn_web::db::fleet_replication::{FleetReplication, replica_root};
use autumn_web::replication::restore::restore;
use autumn_web::replication::{
    DestinationError, ReplicaDestination, ReplicationSettings, RestoreError,
};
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

/// The key prefix of a tenant replica in the fleet layout.
const FLEET_PREFIX: &str = "littleguy/fleet/tenant/";

/// The key prefix of each F1 replica. The owner name follows it.
const F1_PREFIX: &str = "littleguy/tenants/";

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
                bail!("owner `{name}` {}", littleguy_core::tenant_name::RULE);
            }
            if owners[..index].contains(owner) {
                bail!("two tenants have the owner `{name}`");
            }
        }
        let root = root_of(config, db);
        std::fs::create_dir_all(&root)
            .with_context(|| format!("creating the fleet {}", root.display()))?;
        check_root(&root, db)?;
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
        // Each tenant keeps its F1 replica key.
        let destination: Arc<dyn ReplicaDestination> = Arc::new(F1Keys::new(destination));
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
            let root = replica_root(REPLICA_BASE, &key);
            let (file, destination) = (path.clone(), Arc::clone(destination));
            let restored = tokio::task::spawn_blocking(move || {
                restore_missing_file(&destination, &root, &file)
            })
            .await
            .context("restoring the tenant database")??;
            if restored {
                tracing::info!(path = %path.display(), "the tenant database came back from the replica");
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

    /// Closes each tenant. Each close ships the last frames. A ship that
    /// fails at close gets more tries until [`FINAL_FLUSH`] ends. Then the
    /// replication stops.
    pub async fn close(mut self) {
        let deadline = std::time::Instant::now() + FINAL_FLUSH;
        self.replication.set_shutdown_deadline_in(FINAL_FLUSH);
        // The leases go first, or the close waits for them.
        let tenants = std::mem::take(&mut self.tenants);
        drop(tenants);
        self.databases.close_all().await;
        let replication = Arc::clone(&self.replication);
        // The flush gets what is left of the one window.
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        let unshipped = tokio::task::spawn_blocking(move || replication.flush_closing(left)).await;
        match unshipped {
            Ok(names) if names.is_empty() => {}
            Ok(names) => tracing::error!(?names, "the last writes of these tenants did not ship"),
            Err(error) => tracing::error!(%error, "the final flush of the fleet did not run"),
        }
        self.replication.stop();
        if let Some(shipper) = self.shipper.take() {
            let _ = tokio::task::spawn_blocking(move || shipper.join()).await;
        }
    }
}

/// Restores `file` from the replica at `root`. Returns whether a replica
/// was there.
fn restore_missing_file(
    destination: &Arc<dyn ReplicaDestination>,
    root: &str,
    file: &Path,
) -> Result<bool> {
    match restore(destination.as_ref(), root, None, file) {
        Ok(_) => Ok(true),
        Err(RestoreError::NoReplica { .. }) => Ok(false),
        Err(error) => bail!("restoring {} from {root} failed: {error}", file.display()),
    }
}

/// Whether `a` and `b` name one folder. A folder that does not exist yet
/// is compared by its path.
fn same_dir(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// A replica destination that keeps the F1 key of each tenant.
///
/// The fleet writes a tenant under `littleguy/fleet/tenant/<owner>/`. This
/// destination writes it under `littleguy/tenants/<owner>/`, the F1 key,
/// and gives the fleet key back in each list. Every other key stays as it
/// is.
pub struct F1Keys {
    inner: Arc<dyn ReplicaDestination>,
}

impl F1Keys {
    /// The keys of `inner`, with each tenant on its F1 key.
    #[must_use]
    pub fn new(inner: Arc<dyn ReplicaDestination>) -> Self {
        Self { inner }
    }

    /// The key in `inner` of the fleet key `key`.
    fn to_f1(key: &str) -> String {
        key.strip_prefix(FLEET_PREFIX)
            .map_or_else(|| key.to_owned(), |rest| format!("{F1_PREFIX}{rest}"))
    }

    /// The fleet key of the key `key` in `inner`.
    fn to_fleet(key: &str) -> String {
        key.strip_prefix(F1_PREFIX)
            .map_or_else(|| key.to_owned(), |rest| format!("{FLEET_PREFIX}{rest}"))
    }
}

impl ReplicaDestination for F1Keys {
    fn describe(&self) -> String {
        self.inner.describe()
    }

    fn put(&self, key: &str, body: &[u8]) -> Result<(), DestinationError> {
        self.inner.put(&Self::to_f1(key), body)
    }

    fn put_file(&self, key: &str, path: &Path) -> Result<(), DestinationError> {
        self.inner.put_file(&Self::to_f1(key), path)
    }

    fn get(&self, key: &str) -> Result<Vec<u8>, DestinationError> {
        self.inner.get(&Self::to_f1(key))
    }

    fn get_to_file(&self, key: &str, path: &Path) -> Result<(), DestinationError> {
        self.inner.get_to_file(&Self::to_f1(key), path)
    }

    fn list(&self, prefix: &str) -> Result<Vec<String>, DestinationError> {
        let mut found = std::collections::BTreeSet::new();
        found.extend(self.inner.list(&Self::to_f1(prefix))?);
        // A prefix above the tenants, such as `littleguy/fleet/`, also
        // covers each tenant on its F1 key.
        if FLEET_PREFIX.starts_with(prefix) {
            found.extend(self.inner.list(F1_PREFIX)?);
        }
        Ok(found
            .iter()
            .map(|key| Self::to_fleet(key))
            .filter(|key| key.starts_with(prefix))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect())
    }

    fn delete(&self, key: &str) -> Result<(), DestinationError> {
        self.inner.delete(&Self::to_f1(key))
    }
}

/// The runtime file of `owner` in the fleet of `config`, with `db` the
/// database of the host owner. A fleet opens the tenant at the same place.
///
/// # Errors
///
/// Returns an error when the fleet root is the folder of `db`.
pub fn runtime_path(config: &FleetConfig, db: &Path, owner: &OwnerName) -> Result<PathBuf> {
    let root = root_of(config, db);
    check_root(&root, db)?;
    Ok(runtime_of(&root.join(format!("{owner}.db"))))
}

/// Refuses a fleet root that is the folder of `db`. A tenant file there
/// could be a file of the host, such as `lg.db` or `memory.db`.
fn check_root(root: &Path, db: &Path) -> Result<()> {
    if db.parent().is_some_and(|home| same_dir(home, root)) {
        bail!(
            "[fleet] root {} is the folder of {}: give the fleet its own folder",
            root.display(),
            db.display()
        );
    }
    Ok(())
}

/// The runtime file beside the tenant database `path`: `acme.db` gives
/// `acme.harvest.db`, as `HarvestPlugin::sqlite_per_tenant` names it.
#[must_use]
pub fn runtime_of(path: &Path) -> PathBuf {
    path.with_extension("harvest.db")
}

/// The lock of the home folder of an owner, held while its daemon runs.
///
/// It is the lock that a runtime in `lg.db` takes, so a daemon that runs
/// without the fleet cannot open the home at the same time.
#[derive(Debug)]
pub struct HomeLock {
    _file: std::fs::File,
}

/// Takes the home of the owner whose database path is `old`, and moves its
/// runtime to `new` once (ADR 0048).
///
/// The move opens the runtime at `old` first, so a daemon that runs on it
/// stops the move, and the close folds the WAL into the file. Then the home
/// lock keeps every other daemon out. Only the main file moves, and a
/// marker `<old>.moved` names its new place. A runtime at `new` wins: `old`
/// then stays where it is.
///
/// # Errors
///
/// Returns an error when another daemon holds `old` or the home, a WAL is
/// left at `old` or `new`, or the rename fails, as across two file systems.
pub fn take_home(old: &Path, new: &Path) -> Result<HomeLock> {
    // A rename moves a link, not its file, so a link stays where it is.
    if std::fs::symlink_metadata(old).is_ok_and(|meta| meta.file_type().is_symlink()) {
        bail!(
            "{} is a symbolic link: move the file it names into its place, then start again",
            old.display()
        );
    }
    let marker = crate::tenants::moved_marker(old);
    let found = old.exists() && !new.exists();
    if found {
        let held = autumn_harvest_sqlite::SqliteRuntime::open(old)
            .with_context(|| format!("opening {} to move it", old.display()))?;
        drop(held);
    }
    let lock = lock_home(old)?;
    if !found {
        if old.exists() {
            tracing::warn!(
                old = %old.display(),
                new = %new.display(),
                "the runtime of the fleet runs; the old runtime stays unused"
            );
        } else if new.exists() && !marker.exists() {
            // A crash after an earlier move can leave no marker.
            write_marker(&marker, new)?;
        }
        return Ok(lock);
    }
    if std::fs::metadata(with_suffix(old, "-wal")).is_ok_and(|wal| wal.len() > 0) {
        bail!(
            "{} keeps a WAL after its close: stop each process that opens it, then start again",
            old.display()
        );
    }
    for suffix in ["-wal", "-shm"] {
        let stale = with_suffix(new, suffix);
        if stale.exists() {
            bail!(
                "{} is left from an earlier runtime: remove it, then start again",
                stale.display()
            );
        }
    }
    if let Some(parent) = new.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    // The marker comes first. After a crash, the next start moves the file.
    write_marker(&marker, new)?;
    std::fs::rename(old, new).with_context(|| {
        format!(
            "moving {} to {}: keep the fleet root on the file system of the database",
            old.display(),
            new.display()
        )
    })?;
    for suffix in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(with_suffix(old, suffix));
    }
    tracing::info!(old = %old.display(), new = %new.display(), "the runtime moved into the fleet");
    Ok(lock)
}

/// Writes the marker of a runtime that moved to `new`.
fn write_marker(marker: &Path, new: &Path) -> Result<()> {
    std::fs::write(marker, new.display().to_string())
        .with_context(|| format!("writing {}", marker.display()))
}

/// The lock file of a runtime in `db`: `<canonical folder>/<name>.lock`.
/// It makes the folder first.
fn lock_path(db: &Path) -> Result<PathBuf> {
    let home = db
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(home).with_context(|| format!("creating {}", home.display()))?;
    let home = home
        .canonicalize()
        .with_context(|| format!("finding the folder {}", home.display()))?;
    Ok(with_suffix(&home.join(file_name(db)?), ".lock"))
}

/// Takes the lock of the home of `db`: the lock file of a runtime in `db`.
fn lock_home(db: &Path) -> Result<HomeLock> {
    let path = lock_path(db)?;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .with_context(|| format!("opening {}", path.display()))?;
    file.try_lock().map_err(|error| match error {
        std::fs::TryLockError::WouldBlock => {
            anyhow!("another daemon holds the home lock {}", path.display())
        }
        std::fs::TryLockError::Error(error) => {
            anyhow!("locking {} failed: {error}", path.display())
        }
    })?;
    Ok(HomeLock { _file: file })
}

/// The file name of `path`.
fn file_name(path: &Path) -> Result<&std::ffi::OsStr> {
    path.file_name()
        .with_context(|| format!("{} names no file", path.display()))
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
