//! The tenant database of the owner and its replica (ADR `durability`,
//! ADR 0017). Feature `durability`.
//!
//! The owner has a tenant: `<root>/<owner>.db` holds the memory, the
//! episode log, the approvals, the refine overlays and the OAuth
//! connections (ADR 0052). It lives on the `DatabaseFleet` of autumn-web,
//! the engine name of a set of tenant files. Its replication ships the WAL
//! of the file to the replica, and it is the one checkpointer of the file.
//! So the stores open a short connection per call with the checkpoint off
//! (`littleguy_stores::connect_shared`).
//!
//! The runtime of the owner is `<root>/<owner>.harvest.db`, the file name
//! of `HarvestPlugin::sqlite_per_tenant`. It ships beside its tenant, under
//! `<tenant key>/harvest`, the layout of the plugin (ADR 0053). The runtime
//! opens with its checkpoint off. Only its replicator empties the WAL. The
//! same thread folds parts of the WAL into the file between two ships (ADR
//! `the-runtime-folds-its-log-in-steps`).
//!
//! The engine names the replica of a tenant `<prefix>/fleet/tenant/<owner>`.
//! [`F1Keys`] maps that key to the F1 key `<prefix>/tenants/<owner>`, so an
//! F1 replica stays the replica of its owner. The prefix is `littleguy`
//! unless the config names another.
//!
//! A new volume has no tenant file. With `restore_missing`, the file and
//! its runtime come back from the replica before they open.
//!
//! With `[durability.ownership]`, the host claims every slot in zerg before
//! the first open, and renews the lease (ADR 0053). Each file then ships
//! under the epoch of the claim, and a replicator stops at a newer epoch. A
//! host that loses its slots, or whose replicator meets a newer epoch, is
//! fenced: `lg serve` stops, and its next start claims again.
//!
//! The workspace snapshots ship beside the runtime, under `<tenant
//! key>/workspace` (ADR `the-workspace-ships-to-the-replica`).
//!
//! With `aletheia`, the AletheiaDB memory lives on a second fleet in
//! `<root>/memory`, and ships as generations under `<tenant key>/memory`
//! (ADR `aletheiadb-memory-is-durable`).

mod freshness;
#[cfg(feature = "aletheia")]
mod memory;
mod ownership;
mod release;
mod ship_hold;
#[cfg(feature = "subthreads")]
mod threads;
mod workspace;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use autumn_web::config::{DatabaseFleetConfig, ReplicationConfig, ReplicationS3Config};
use autumn_web::db::fleet::{DatabaseFleet, FleetDatabase};
use autumn_web::db::fleet_ownership::{FleetOwnership, OwnerId, SlotOwnershipStore, SlotRange};
use autumn_web::db::fleet_replication::{FleetReplication, replica_root};
use autumn_web::fleet_layout::FleetDbKey;
use autumn_web::replication::restore::restore;
use autumn_web::replication::segment::{epochs_prefix, parse_epoch_marker_key};
use autumn_web::replication::{
    DestinationError, ReplicaDestination, ReplicationSettings, ReplicationStatus, Replicator,
    RestoreError, TickReport,
};
use autumn_web::sharding::ShardLease;
use autumn_web::time::{ClockSource, SystemClock};
// Cargo unifies this backend choice with autumn-web, which calls the gzip encoder.
use flate2 as _;
use littleguy_core::slot_watch::{SlotWatch, watch_slot};
use littleguy_core::sprite_hold::lapse_holds;
use littleguy_core::tenant_name::is_tenant_name;
use littleguy_core::{DurabilityConfig, OwnerName, Replica};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use littleguy_stores::SqliteStores;
use littleguy_stores::held_lock::HeldLock;
use littleguy_stores::wal_steps::WalSteps;
#[cfg(feature = "aletheia")]
pub use memory::{DATA_DIR, MEMORY_DIR, forget_backup, memory_exists, memory_path};
pub use ownership::ZergOwnership;

/// The directory of the tenant database when the config names none,
/// beside the database. It keeps the name from before ADR `durability`, so
/// a disk of an earlier release opens as it is.
pub const ROOT_DIR: &str = "fleet";

/// The part of a tenant key after the prefix, in the engine layout.
const ENGINE_TENANTS: &str = "fleet/tenant/";

/// The part of a tenant key after the prefix, in the F1 layout. The owner
/// name follows it.
const F1_TENANTS: &str = "tenants/";

/// The path of the tenant database in the root. F1 used it too.
const TENANT_PATH: &str = "{tenant}.db";

/// The old files of the stores that move into the tenant.
const IMPORTED_FILES: [&str; 3] = [
    crate::memory::IMPORTED_FILE,
    "overlays.db.imported",
    "san-mateo.db.imported",
];

/// How long the close of the tenant may ship its last frames.
const FINAL_FLUSH: Duration = Duration::from_secs(30);

/// The lag at which the replication reports itself down.
const LAG_ALERT: Duration = Duration::from_secs(300);

/// The engine name of the runtime under its tenant key, as the plugin of
/// autumn-harvest names it.
const RUNTIME_ENGINE: &str = "harvest";

/// The names of the replicas in the metrics.
const RUNTIME: &str = "runtime";
const TENANT: &str = "tenant";
#[cfg(all(feature = "aletheia", feature = "otel"))]
const MEMORY: &str = "memory";
#[cfg(feature = "subthreads")]
const THREAD: &str = "thread";

/// How often the fence watch reads the epoch of the tenant.
const FENCE_POLL: Duration = Duration::from_secs(5);

/// A gap between two polls of a lapse that is longer than this is a pause
/// of the Sprite. One poll waits [`FENCE_POLL`] and one renewal of at most
/// twenty seconds, so an awake host never leaves a gap this long.
const WAKE_GAP: Duration = Duration::from_secs(60);

/// The hold of the Sprite while a lapsed lease renews (M5.5).
///
/// A Sprite pauses about thirty seconds after it goes idle. A renewal
/// that fails on a dead connection then never gets its next try, and the
/// lease stays lapsed through each wake. The hold keeps the Sprite running
/// while the watch renews. It counts only the time that the host is awake,
/// and lets go at the cap of `lapse_holds`, so a zerg that does not answer
/// does not bill a Sprite that does nothing. Each wake gets a hold of its
/// own.
#[derive(Debug)]
struct LapseHold {
    /// The time of the last poll.
    last: Instant,
    /// The awake time of the lapse since the last wake.
    held: Duration,
    /// The guard, until the cap.
    guard: Option<crate::sprite_task::Busy>,
}

impl LapseHold {
    /// Starts the hold of a lapse at `now`.
    fn start(now: Instant) -> Self {
        Self {
            last: now,
            held: Duration::ZERO,
            guard: Some(crate::sprite_task::busy()),
        }
    }

    /// Counts the time since the last poll at `now`. A pause starts the
    /// count again. Returns whether the hold just let go at its cap.
    fn poll(&mut self, now: Instant) -> bool {
        let gap = now.saturating_duration_since(self.last);
        self.last = now;
        self.held = if gap > WAKE_GAP {
            Duration::ZERO
        } else {
            self.held.saturating_add(gap)
        };
        let ms = u64::try_from(self.held.as_millis()).unwrap_or(u64::MAX);
        if lapse_holds(ms) {
            if self.guard.is_none() {
                self.guard = Some(crate::sprite_task::busy());
            }
            false
        } else {
            self.guard.take().is_some()
        }
    }
}

/// Whether a pass of the epoch watch holds the Sprite. A lapse past its
/// cap holds nothing, so an outage of zerg does not keep an idle Sprite
/// running through the renewal of each pass. The next wake holds again.
fn pass_holds(lapse: Option<&LapseHold>) -> bool {
    lapse.is_none_or(|lapse| lapse.guard.is_some())
}

/// The pause of a runtime shipper between two checks of its stop flag.
const STOP_POLL: Duration = Duration::from_millis(100);

/// The open tenant database of the owner.
pub struct Tenant {
    owner: OwnerName,
    key: FleetDbKey,
    /// The epoch the tenant opened under. `None` without ownership.
    epoch: Option<u64>,
    path: PathBuf,
    runtime: PathBuf,
    /// Holds the database open while its daemon runs. The fence watch opens
    /// it again after a lapse of the lease closed it.
    open: Arc<Mutex<OpenTenant>>,
}

/// The tenant database in the fleet, and the lease that holds it open.
struct OpenTenant {
    database: FleetDatabase,
    _lease: ShardLease,
}

impl OpenTenant {
    fn of(database: FleetDatabase) -> Self {
        let lease = database.lease();
        Self {
            database,
            _lease: lease,
        }
    }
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

/// The thread that ships the runtime of one owner.
struct RuntimeShipper {
    owner: OwnerName,
    stop: Arc<AtomicBool>,
    thread: std::thread::JoinHandle<()>,
}

/// The renew loop of the slot ownership.
struct OwnershipLoop {
    stop: CancellationToken,
    task: tokio::task::JoinHandle<()>,
}

/// Why a host stopped serving: it lost its slots, or a newer epoch took
/// its replica. Clones share one signal.
#[derive(Clone, Default)]
pub struct Fence {
    why: Arc<Mutex<Option<String>>>,
    told: Arc<tokio::sync::Notify>,
}

impl std::fmt::Debug for Fence {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Fence")
            .field("why", &self.reason())
            .finish()
    }
}

impl Fence {
    /// Marks the host fenced, for `why`. The first reason stays.
    pub fn raise(&self, why: String) {
        let first = {
            let mut slot = self.why.lock().unwrap_or_else(PoisonError::into_inner);
            let first = slot.is_none();
            if first {
                *slot = Some(why);
            }
            first
        };
        if first {
            self.told.notify_waiters();
            self.told.notify_one();
        }
    }

    /// Why the host is fenced, if it is.
    #[must_use]
    pub fn reason(&self) -> Option<String> {
        self.why
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Waits until the host is fenced, and says why.
    pub async fn wait(&self) -> String {
        loop {
            let told = self.told.notified();
            if let Some(why) = self.reason() {
                return why;
            }
            told.await;
        }
    }
}

/// The durable files of the owner: its tenant, and the threads that ship
/// the tenant and the runtime.
pub struct Durability {
    databases: DatabaseFleet,
    replication: Arc<FleetReplication>,
    shipper: Option<std::thread::JoinHandle<()>>,
    /// The tenant. It is `None` only while it opens and after the close.
    tenant: Option<Tenant>,
    destination: Arc<dyn ReplicaDestination>,
    settings: ReplicationSettings,
    /// The first part of each replica key.
    prefix: String,
    /// Whether a missing file comes back from the replica.
    #[cfg(feature = "subthreads")]
    restore_missing: bool,
    /// The database that the workspace and the house keys live beside.
    db: PathBuf,
    runtime: Mutex<Option<RuntimeShipper>>,
    ownership: Option<OwnershipLoop>,
    watch: Option<tokio::task::JoinHandle<()>>,
    fence: Fence,
    /// The section that opened the files. The memory fleet reads it.
    #[cfg(feature = "aletheia")]
    config: DurabilityConfig,
    /// The memory fleet, once the memory opens.
    #[cfg(feature = "aletheia")]
    memory: tokio::sync::Mutex<Option<memory::MemoryFleet>>,
}

/// The memory that [`Durability::open_memory`] opened.
#[cfg(feature = "aletheia")]
#[derive(Debug)]
pub struct OpenMemory {
    /// The database. The fleet keeps it open until
    /// [`Durability::close_memory`] or the close.
    pub db: autumn_plugin_aletheiadb::AletheiaDb,
    /// The AletheiaDB data directory of the memory.
    pub data: PathBuf,
    /// How long the open took, in milliseconds.
    pub open_millis: u64,
}

impl std::fmt::Debug for Durability {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Durability")
            .field("root", &self.databases.root())
            .field("tenant", &self.tenant)
            .finish_non_exhaustive()
    }
}

impl Durability {
    /// Opens the tenant of `owner`. It lives in `config.root`, or in
    /// `fleet` beside `db`. With `[durability.ownership]`, the host first
    /// claims its slots in zerg with `fleet_token`.
    ///
    /// # Errors
    ///
    /// Returns an error when the owner name is no tenant name, the replica
    /// is not usable, for example a missing key variable, the fleet token
    /// is missing, zerg refuses the claim, or a file does not restore or
    /// open.
    pub async fn open(
        config: &DurabilityConfig,
        db: &Path,
        owner: &OwnerName,
        fleet_token: Option<String>,
    ) -> Result<Self> {
        let store: Option<Arc<dyn SlotOwnershipStore>> = match &config.ownership {
            Some(section) => {
                let token = fleet_token
                    .filter(|token| !token.trim().is_empty())
                    .with_context(|| {
                        format!(
                            "[durability.ownership] needs the fleet token in {}",
                            section.token_env
                        )
                    })?;
                Some(Arc::new(ZergOwnership::new(section.url.clone(), token)))
            }
            None => None,
        };
        Self::open_with(config, db, owner, store).await
    }

    /// As [`open`](Self::open), with the ownership store `store` in place
    /// of zerg. Tests hold the table in memory.
    async fn open_with(
        config: &DurabilityConfig,
        db: &Path,
        owner: &OwnerName,
        store: Option<Arc<dyn SlotOwnershipStore>>,
    ) -> Result<Self> {
        let name = owner.as_str();
        if !is_tenant_name(name) {
            bail!("owner `{name}` {}", littleguy_core::tenant_name::RULE);
        }
        let root = root_of(config, db);
        crate::paths::private_folder(&root)?;
        check_root(&root, db)?;
        // The stores that moved into the tenant keep their old rows.
        let home = db.parent().unwrap_or_else(|| Path::new("."));
        for name in IMPORTED_FILES {
            crate::paths::close_retired(home, name)?;
        }
        let fleet = DatabaseFleet::builder(fleet_config(&root)?)
            .build()
            .map_err(|error| {
                anyhow!(
                    "the tenant folder {} does not open: {error}",
                    root.display()
                )
            })?;
        let settings = replication_config(config);
        // The S3 destination uses a blocking client, so it starts off the
        // async threads.
        let destination = tokio::task::spawn_blocking(move || {
            autumn_web::replication::build_destination(&settings, None)
                .map_err(|error| anyhow!("the replica is not usable: {error}"))
        })
        .await
        .context("building the replica")??;
        if let Replica::Path(replica) = &config.replica {
            private_replica(replica, &config.prefix, owner)?;
        }
        // The tenant keeps its F1 replica key.
        let destination: Arc<dyn ReplicaDestination> =
            Arc::new(F1Keys::new(destination, &config.prefix));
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
            .map_err(|_| anyhow!("the tenant folder replicates already"))?;
        // The claim comes before the first open, so each file opens under
        // the epoch of this host.
        let ownership = match (&config.ownership, store) {
            (Some(section), Some(store)) => Some(claim_slots(&fleet, section, store).await?),
            _ => None,
        };
        let shipper = replication
            .spawn_loop()
            .context("starting the replication")?;
        #[cfg(feature = "otel")]
        freshness::watch(TENANT, &replication);
        ship_hold::watch(&replication);
        let mut opened = Self {
            databases: fleet,
            replication,
            shipper: Some(shipper),
            tenant: None,
            destination: Arc::clone(&destination),
            settings: replication_settings(config, &root),
            prefix: config.prefix.clone(),
            #[cfg(feature = "subthreads")]
            restore_missing: config.restore_missing,
            db: db.to_path_buf(),
            runtime: Mutex::new(None),
            ownership,
            watch: None,
            fence: Fence::default(),
            #[cfg(feature = "aletheia")]
            config: config.clone(),
            #[cfg(feature = "aletheia")]
            memory: tokio::sync::Mutex::new(None),
        };
        match opened
            .open_tenant(owner, config.restore_missing, &destination)
            .await
        {
            Ok(tenant) => opened.tenant = Some(tenant),
            Err(error) => {
                opened.close().await;
                return Err(error);
            }
        }
        if opened.ownership.is_some()
            && let Some(tenant) = &opened.tenant
        {
            opened.watch = Some(tokio::spawn(watch_epoch(
                opened.databases.clone(),
                tenant.key.clone(),
                tenant.epoch,
                Arc::clone(&tenant.open),
                opened.fence.clone(),
            )));
        }
        Ok(opened)
    }

    /// The fence of the host. It rises when the host loses its slots, or
    /// when a newer epoch takes a replica.
    #[must_use]
    pub fn fence(&self) -> Fence {
        self.fence.clone()
    }

    /// Starts to ship the runtime of the owner. Call it once the daemon
    /// opened its runtime with `SqliteRuntime::open_replicated`, and
    /// listens. The receiver turns true once the first copy of the file
    /// shipped.
    ///
    /// # Errors
    ///
    /// Returns an error when the tenant closed, the runtime ships already,
    /// or the thread does not start.
    pub fn ship_runtime(&self) -> Result<watch::Receiver<bool>> {
        let tenant = self.tenant().context("the tenant database is closed")?;
        if self
            .runtime
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
        {
            bail!("the runtime of {} ships already", tenant.owner);
        }
        let settings = ReplicationSettings {
            database_path: tenant.runtime.clone(),
            root: runtime_root(&self.prefix, &tenant.key),
            ..runtime_settings(&self.settings)
        };
        let (tx, copied) = watch::channel(false);
        let shipper = start_shipper(
            settings,
            &self.destination,
            tenant.epoch,
            &self.fence,
            &tenant.owner,
            self.workspace_place(&tenant.key),
            Shipped {
                replica: RUNTIME,
                copied: Some(tx),
                hold: ship_hold::ShipHold::default(),
            },
        )?;
        *self.runtime.lock().unwrap_or_else(PoisonError::into_inner) = Some(shipper);
        tracing::info!(owner = %tenant.owner, "the runtime starts to ship");
        Ok(copied)
    }

    /// Where the workspace of the tenant `key` lives and ships.
    fn workspace_place(&self, key: &FleetDbKey) -> workspace::Place {
        workspace::Place::new(
            Arc::clone(&self.destination),
            &replica_root(&self.prefix, key),
            &self.db,
        )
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
            let root = replica_root(&self.prefix, &key);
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
        // The fleet makes or restores the file with the mode of the process.
        // SQLite gives each later log the mode of the file.
        crate::paths::close_database(&path)?;
        let file = path.clone();
        tokio::task::spawn_blocking(move || SqliteStores::create_shared(&file))
            .await
            .context("preparing the tenant database")?
            .with_context(|| format!("preparing {}", path.display()))?;
        tracing::info!(path = %path.display(), "the tenant database is open");
        // The lease can lapse during preparation. Keep the epoch we opened under.
        let epoch = database.epoch().map(autumn_web::lock::FencingToken::get);
        let runtime = runtime_of(&path);
        let (root, file, replica) = (
            runtime_root(&self.prefix, &key),
            runtime.clone(),
            Arc::clone(destination),
        );
        let workspace = self.workspace_place(&key);
        tokio::task::spawn_blocking(move || {
            settle_runtime(&replica, &root, &file, &workspace, epoch, restore_missing)
        })
        .await
        .context("preparing the runtime")??;
        crate::paths::close_database(&runtime)?;
        Ok(Tenant {
            owner: owner.clone(),
            key,
            epoch,
            runtime,
            path,
            open: Arc::new(Mutex::new(OpenTenant::of(database))),
        })
    }

    /// The memory directory of the owner: `<root>/memory/<owner>.aletheia`.
    ///
    /// # Errors
    ///
    /// Returns an error when the tenant closed.
    #[cfg(feature = "aletheia")]
    pub fn memory_path(&self) -> Result<PathBuf> {
        let tenant = self.tenant().context("the tenant database is closed")?;
        Ok(self
            .root()
            .join(MEMORY_DIR)
            .join(format!("{}.aletheia", tenant.owner)))
    }

    /// Opens the AletheiaDB memory of the owner on the memory fleet, with
    /// the engine settings `template` (ADR `aletheiadb-memory-is-durable`).
    /// A missing directory comes back from the replica first, when the
    /// config asks. The first call builds the fleet, and later calls keep
    /// its settings.
    ///
    /// # Errors
    ///
    /// Returns an error when the tenant closed, the memory is open already,
    /// the fleet does not build, or the directory does not restore or open.
    #[cfg(feature = "aletheia")]
    pub async fn open_memory(
        &self,
        template: autumn_plugin_aletheiadb::AletheiaDbConfig,
    ) -> Result<OpenMemory> {
        let tenant = self.tenant().context("the tenant database is closed")?;
        let mut slot = self.memory.lock().await;
        if slot.is_none() {
            *slot = Some(memory::MemoryFleet::build(
                &self.config,
                self.root(),
                &tenant.owner,
                template,
                &self.destination,
                &self.databases,
            )?);
        }
        let fleet = slot.as_mut().context("the memory fleet did not build")?;
        let started = std::time::Instant::now();
        let db = fleet.open().await?;
        let data = fleet.path().join(DATA_DIR);
        drop(slot);
        let open_millis = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        Ok(OpenMemory {
            db,
            data,
            open_millis,
        })
    }

    /// Closes the memory, which ships its last generation. A later
    /// [`open_memory`](Self::open_memory) opens it again.
    #[cfg(feature = "aletheia")]
    pub async fn close_memory(&self) {
        if let Some(fleet) = self.memory.lock().await.as_mut() {
            fleet.close_memory().await;
        }
    }

    /// The tenant of the owner. It is `None` only after the close.
    #[must_use]
    pub const fn tenant(&self) -> Option<&Tenant> {
        self.tenant.as_ref()
    }

    /// The directory of the tenant database.
    #[must_use]
    pub fn root(&self) -> &Path {
        self.databases.root()
    }

    /// Closes the tenant and the runtime. Each close ships the last frames.
    /// A ship that fails at close gets more tries until [`FINAL_FLUSH`]
    /// ends. Then the replication stops.
    pub async fn close(mut self) {
        if let Some(watch) = self.watch.take() {
            watch.abort();
            // The watch holds the tenant open: it ends before the tenant
            // closes.
            let _ = watch.await;
        }
        // The daemon closed its runtime, so the shipper ships the last frames
        // and stops.
        let runtime = self
            .runtime
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(runtime) = runtime {
            runtime.stop.store(true, Ordering::Release);
            let owner = runtime.owner;
            if tokio::task::spawn_blocking(move || runtime.thread.join())
                .await
                .map_or(true, |joined| joined.is_err())
            {
                tracing::error!(%owner, "the runtime shipper did not end cleanly");
            }
        }
        // The memory closes first, with its own window, so its last
        // generation ships before the slots go. The tenant then gets a
        // whole window of its own.
        #[cfg(feature = "aletheia")]
        let memory = match self.memory.get_mut().take() {
            Some(memory) => Some(memory.close(FINAL_FLUSH).await),
            None => None,
        };
        let deadline = std::time::Instant::now() + FINAL_FLUSH;
        self.replication.set_shutdown_deadline_in(FINAL_FLUSH);
        // The lease goes first, or the close waits for it.
        drop(self.tenant.take());
        self.databases.close_all().await;
        let replication = Arc::clone(&self.replication);
        // The flush gets what is left of the one window.
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        let unshipped = tokio::task::spawn_blocking(move || replication.flush_closing(left)).await;
        match unshipped {
            Ok(names) if names.is_empty() => {}
            Ok(names) => tracing::error!(?names, "the last writes of the tenant did not ship"),
            Err(error) => tracing::error!(%error, "the final flush of the tenant did not run"),
        }
        self.replication.stop();
        if let Some(shipper) = self.shipper.take() {
            let _ = tokio::task::spawn_blocking(move || shipper.join()).await;
        }
        // The release comes last. It ends the lease only when nothing that
        // committed is left unshipped. A move in zerg waits for it.
        if let Some(ownership) = self.ownership.take() {
            ownership.stop.cancel();
            let _ = ownership.task.await;
            if self.fence.reason().is_none() {
                // Each fleet that shares the claim votes once (autumn-web
                // #3826). The memory votes first. The tenant fleet casts
                // the last vote, and the slots go only when both are ready.
                #[cfg(feature = "aletheia")]
                if let Some(memory) = &memory {
                    memory.release_ownership().await;
                }
                if self.release_slots().await {
                    tracing::info!("the host released its slots");
                }
            }
        }
        // The fleets keep their volume locks until the release is over.
        #[cfg(feature = "aletheia")]
        drop(memory);
    }

    /// Casts the release vote of the tenant fleet, the last vote. The
    /// engine tries each volume lock once. A child that this process forks
    /// at that moment makes the try fail, so the release then waits for the
    /// locks itself (issue #366).
    async fn release_slots(&self) -> bool {
        if self.databases.release_ownership().await {
            return true;
        }
        let Some(ownership) = self.databases.ownership() else {
            return false;
        };
        let root = self.databases.root().to_path_buf();
        // The memory fleet is there only when the claim has two members.
        #[cfg(feature = "aletheia")]
        let roots = if ownership.members() > 1 {
            vec![root.join(MEMORY_DIR), root]
        } else {
            vec![root]
        };
        #[cfg(not(feature = "aletheia"))]
        let roots = vec![root];
        release::release_when_alone(ownership, roots).await
    }
}

/// Keeps the part of the folder replica at `replica` that holds `owner`
/// to the user of `lg serve`: `<replica>/<prefix>/tenants/<owner>` gets
/// mode 0700. The tenant, the runtime and the memory all ship there, and
/// each object is a copy of what the owner says or knows. The folders above
/// it keep their modes, because other agents can share them.
///
/// Some mounts hold one mode for each file. There the mount says who reads
/// the replica, so a mode that cannot be set is a warning.
///
/// # Errors
///
/// Returns an error when the folder cannot be made.
fn private_replica(replica: &Path, prefix: &str, owner: &OwnerName) -> Result<()> {
    let folder = replica.join(prefix).join(F1_TENANTS).join(owner.as_str());
    crate::paths::private_folder(&folder)?;
    if let Err(error) = crate::paths::close_folder(&folder) {
        tracing::warn!(
            error = %format!("{error:#}"),
            "other users of this machine may read the replica: mount it for this user only"
        );
    }
    Ok(())
}

/// The replica root of the runtime of the tenant `key` under `prefix`: the
/// layout of the plugin of autumn-harvest (`tenant_harvest_replica_root`).
fn runtime_root(prefix: &str, key: &FleetDbKey) -> String {
    format!("{}/{RUNTIME_ENGINE}", replica_root(prefix, key))
}

/// Claims every slot for this host in zerg, and starts the renew loop.
async fn claim_slots(
    fleet: &DatabaseFleet,
    section: &littleguy_core::DurabilityOwnership,
    store: Arc<dyn SlotOwnershipStore>,
) -> Result<OwnershipLoop> {
    let owner = OwnerId::new(section.host.clone())
        .map_err(|error| anyhow!("[durability.ownership] host: {error}"))?;
    let ownership = Arc::new(
        FleetOwnership::new(
            store,
            owner,
            vec![SlotRange::ALL],
            Duration::from_secs(section.lease_secs),
        )
        .map_err(|error| anyhow!("[durability.ownership]: {error}"))?,
    );
    let report = fleet
        .start_ownership(Arc::clone(&ownership))
        .await
        .map_err(|error| anyhow!("the slot ownership did not start: {error}"))?;
    if let Some((_, error)) = report.failed.first() {
        bail!(
            "zerg did not grant the slots of this host at {}: {error}. Check that [durability.ownership] url is the address of your zerg, and that it runs (README.md, Durability)",
            section.url
        );
    }
    if !report.waiting.is_empty() {
        bail!(
            "another host holds the slots of this owner in zerg; move the tenant there, or wait for its lease"
        );
    }
    tracing::info!(host = %section.host, "the host claimed its slots in zerg");
    let stop = CancellationToken::new();
    let task = fleet.spawn_ownership(stop.clone());
    Ok(OwnershipLoop { stop, task })
}

/// Raises `fence` when the tenant `key` can no longer serve under the epoch
/// `opened`: the host lost the slot, or holds it under another epoch.
///
/// A local lease that ran out is a lapse, not a loss (ADR
/// `a-lapsed-lease-renews`). A Sprite that sleeps through its lease wakes
/// with the local lease over, while zerg still holds the slot for it. So
/// the watch renews at once, each poll, until zerg answers. The fleet
/// closes the tenant at the lapse, so the watch opens it again once the
/// lease runs. A renewal that zerg refuses drops the claim, and the fence
/// rises.
async fn watch_epoch(
    fleet: DatabaseFleet,
    key: FleetDbKey,
    opened: Option<u64>,
    open: Arc<Mutex<OpenTenant>>,
    fence: Fence,
) {
    let mut every = tokio::time::interval(FENCE_POLL);
    every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // A lapse holds the Sprite running while the watch renews.
    let mut lapse: Option<LapseHold> = None;
    loop {
        every.tick().await;
        // A renewal that a pause freezes looks like a lapse at the wake.
        // A lapse past its cap does not hold.
        let _pass = pass_holds(lapse.as_ref()).then(littleguy_core::sprite_hold::busy_soon);
        let Some(ownership) = fleet.ownership().cloned() else {
            return;
        };
        let slot = key.routing_slot();
        let live = ownership
            .epoch_for(slot)
            .map(autumn_web::lock::FencingToken::get);
        let held = ownership
            .held()
            .into_iter()
            .find(|(range, _)| range.contains(slot))
            .map(|(_, epoch)| epoch.get());
        match watch_slot(live, held, opened) {
            SlotWatch::Serving => {
                if reopen_closed(&fleet, &key, &open).await && lapse.is_some() {
                    tracing::info!(tenant = %key, "the host renewed its lapsed lease and serves on");
                }
                lapse = None;
            }
            SlotWatch::Lapsed => {
                match lapse.as_mut() {
                    None => {
                        tracing::warn!(tenant = %key, "the local lease of the tenant ran out; the host renews it now");
                        lapse = Some(LapseHold::start(Instant::now()));
                        crate::telemetry::metrics::replica_event(TENANT, "lapsed", 1);
                    }
                    Some(renewing) => {
                        if renewing.poll(Instant::now()) {
                            tracing::warn!(tenant = %key, "zerg has not renewed the lease in two minutes; the Sprite may pause, and the next wake tries again");
                        }
                    }
                }
                let report = ownership.refresh().await;
                if let Some((_, error)) = report.failed.first() {
                    tracing::warn!(tenant = %key, %error, "the renewal did not land; the next poll tries again");
                }
            }
            SlotWatch::Lost => {
                fence.raise(format!(
                    "the tenant {key} opened under epoch {opened:?} and holds {live:?} now, with {held:?} kept"
                ));
                return;
            }
        }
    }
}

/// Opens the tenant `key` again when the fleet closed it, and swaps in the
/// new lease. Returns whether it opened the tenant again.
async fn reopen_closed(fleet: &DatabaseFleet, key: &FleetDbKey, open: &Mutex<OpenTenant>) -> bool {
    let closed = open
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .database
        .closed()
        .is_cancelled();
    if !closed {
        return false;
    }
    match fleet.open(key).await {
        Ok(database) => {
            *open.lock().unwrap_or_else(PoisonError::into_inner) = OpenTenant::of(database);
            tracing::info!(tenant = %key, "the tenant database is open again and ships");
            crate::telemetry::metrics::replica_event(TENANT, "reopened", 1);
            true
        }
        Err(error) => {
            tracing::warn!(tenant = %key, %error, "the tenant database did not open again; the next poll tries again");
            false
        }
    }
}

/// What a ship that checkpointed did, for the log and the slow page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShipKind {
    /// The ship folded the WAL into the file and truncated it.
    Checkpoint,
    /// The ship checkpointed, then uploaded a new base snapshot.
    Snapshot,
}

/// What `report` did to the runtime file, when it checkpointed.
const fn ship_kind(report: &TickReport) -> Option<ShipKind> {
    if report.snapshot_taken {
        Some(ShipKind::Snapshot)
    } else if report.checkpointed {
        Some(ShipKind::Checkpoint)
    } else {
        None
    }
}

/// Records a ship of the runtime that took `took`, when it checkpointed
/// (ADR `a-busy-runtime-drives-again`).
///
/// A checkpoint holds the write lock of the runtime file. The engine waits
/// 5 s for that lock, and its drive fails after that. The replicator does
/// not time its checkpoint alone, so the time of the whole ship stands in
/// for it. It is an upper bound: the upload of a ship holds no lock. Each
/// such ship goes in the log. One that the profiler counts as slow goes on
/// the slow page too, beside the busy drives of the engine.
fn note_ship(owner: &OwnerName, report: &TickReport, took: Duration) {
    let Some(kind) = ship_kind(report) else {
        return;
    };
    let what = match kind {
        ShipKind::Checkpoint => "checkpoint",
        ShipKind::Snapshot => "checkpoint and snapshot",
    };
    tracing::info!(
        %owner,
        ship = what,
        took_ms = took.as_millis(),
        bytes = report.bytes,
        pending_bytes = report.pending_bytes,
        "the runtime ship checkpointed the WAL"
    );
    let profiler = littleguy_stores::sql_profile::global();
    if took >= profiler.slow() {
        profiler.note(
            littleguy_stores::sql_profile::DbName::Runtime,
            littleguy_stores::sql_profile::SlowKind::Checkpoint,
            took,
            Some(format!("replicator {what}")),
        );
    }
}

/// What a shipper tells about its ships.
struct Shipped {
    /// The name of the replica in the metrics.
    replica: &'static str,
    /// Turns true at the first ship that works. That ship holds the copy of
    /// the whole file, because a new replicator starts with one.
    copied: Option<watch::Sender<bool>>,
    /// Holds the Sprite from a ship that failed until one works.
    hold: ship_hold::ShipHold,
}

impl Shipped {
    /// Tells a ship that worked, with its `report`.
    fn worked(&mut self, report: &TickReport) {
        self.hold.note(false, Instant::now());
        freshness::shipped(self.replica, report);
        if let Some(copied) = &self.copied {
            copied.send_if_modified(|done| !std::mem::replace(done, true));
        }
    }

    /// Tells a ship that failed.
    fn failed(&mut self) {
        self.hold.note(true, Instant::now());
        freshness::failed(self.replica);
    }
}

/// Starts a thread that ships the runtime file of `settings` and the files
/// of `workspace` for `owner` under `epoch` until its stop is set. It tells
/// each ship to `shipped`.
fn start_shipper(
    settings: ReplicationSettings,
    destination: &Arc<dyn ReplicaDestination>,
    epoch: Option<u64>,
    fence: &Fence,
    owner: &OwnerName,
    workspace: workspace::Place,
    mut shipped: Shipped,
) -> Result<RuntimeShipper> {
    let interval = settings.sync_interval;
    let steps = WalSteps::new(&settings.database_path);
    let status = Arc::new(ReplicationStatus::new(destination.describe()));
    let replicator = Replicator::new(settings, Arc::clone(destination), status).with_epoch(epoch);
    let stop = Arc::new(AtomicBool::new(false));
    let thread = {
        let stop = Arc::clone(&stop);
        let fence = fence.clone();
        let owner = owner.clone();
        let files = Files {
            replicator,
            workspace: workspace::Shipper::new(workspace),
            steps,
        };
        std::thread::Builder::new()
            .name(format!("lg-{}-{owner}", shipped.replica))
            .spawn(move || {
                ship_runtime_loop(files, &stop, interval, &fence, &owner, &mut shipped);
            })
            .context("starting the runtime shipper")?
    };
    Ok(RuntimeShipper {
        owner: owner.clone(),
        stop,
        thread,
    })
}

/// What the thread of one runtime works on.
struct Files {
    replicator: Replicator,
    workspace: workspace::Shipper,
    /// The folds of the WAL of the runtime between two ships.
    steps: WalSteps,
}

/// Ships one runtime every `interval` until `stop`, then ships what is
/// left. A newer epoch at the replica raises `fence`.
///
/// Each pass ships the files of the `workspace` first, because the runtime
/// names them. A pass that fails there still ships the runtime: the
/// conversation matters more than the files.
fn ship_runtime_loop(
    files: Files,
    stop: &AtomicBool,
    interval: Duration,
    fence: &Fence,
    owner: &OwnerName,
    shipped: &mut Shipped,
) {
    let Files {
        mut replicator,
        mut workspace,
        mut steps,
    } = files;
    while !stop.load(Ordering::Acquire) {
        // A pause in the middle of a ship cuts its upload (issue #289).
        let shipping = littleguy_core::sprite_hold::busy_soon();
        ship_pass(&mut replicator, &mut workspace, owner, shipped);
        drop(shipping);
        if let Some(newest) = replicator.fenced_by() {
            fence.raise(format!(
                "epoch {newest} took the runtime replica of {owner}"
            ));
            return;
        }
        let wait = shipped.hold.wait(interval);
        fold_until(&mut steps, stop, Instant::now() + wait, owner);
    }
    drop(steps);
    // The final ship: one segment a tick, until the WAL is caught up.
    let deadline = std::time::Instant::now() + FINAL_FLUSH;
    let _shipping = littleguy_core::sprite_hold::busy_soon();
    loop {
        if ship_pass(&mut replicator, &mut workspace, owner, shipped) {
            return;
        }
        if replicator.fenced_by().is_some() || std::time::Instant::now() >= deadline {
            tracing::error!(%owner, "the last writes of the runtime or the workspace did not all ship");
            return;
        }
    }
}

/// Waits until `until` or a stop, and folds the WAL of the runtime in steps
/// meanwhile (ADR `the-runtime-folds-its-log-in-steps`). No pin is left at
/// the end, because the next tick may truncate the WAL.
fn fold_until(steps: &mut WalSteps, stop: &AtomicBool, until: Instant, owner: &OwnerName) {
    // A step that failed waits for the next tick, so a broken file writes
    // one warning a tick.
    let mut folds = true;
    while Instant::now() < until && !stop.load(Ordering::Acquire) {
        std::thread::sleep(STOP_POLL);
        if !folds {
            continue;
        }
        match steps.poll() {
            Ok(None) => {}
            Ok(Some(done)) => tracing::info!(
                %owner,
                frames = done.frames,
                folded = done.folded,
                took_ms = done.took.as_millis(),
                "the runtime folded a part of its WAL"
            ),
            Err(error) => {
                tracing::warn!(%owner, %error, "the runtime did not fold its WAL");
                folds = false;
            }
        }
    }
    if let Err(error) = steps.release() {
        tracing::warn!(%owner, %error, "the WAL of the runtime kept its pin");
    }
}

/// One pass: the workspace, then a tick of the runtime. Returns whether
/// the pass left nothing to ship.
fn ship_pass(
    replicator: &mut Replicator,
    workspace: &mut workspace::Shipper,
    owner: &OwnerName,
    shipped: &mut Shipped,
) -> bool {
    let before = upload_workspace(workspace, owner);
    let started = Instant::now();
    let report = match replicator.tick() {
        Ok(report) => report,
        Err(error) => {
            tracing::warn!(%owner, %error, "the runtime did not ship");
            shipped.failed();
            return false;
        }
    };
    note_ship(owner, &report, started.elapsed());
    shipped.worked(&report);
    if replicator.fenced_by().is_some() {
        return false;
    }
    let caught_up = report.pending_bytes == 0;
    // An op can save a snapshot and commit its state during the tick. The
    // tick then shipped a state that names a file that the first upload did
    // not see, so a second one follows at once.
    let Some(before) = before else {
        return false;
    };
    let after = upload_workspace(workspace, owner);
    if let Err(error) = workspace.prune(&before, caught_up) {
        // The next pass tries again. The replica only holds too much.
        tracing::warn!(%owner, error = %format!("{error:#}"), "an old workspace snapshot stays in the replica");
    }
    after.is_some() && caught_up && report.segments == 0
}

/// Ships the new files of the workspace. Returns what the disk held, or
/// `None` when a file did not ship.
fn upload_workspace(
    workspace: &mut workspace::Shipper,
    owner: &OwnerName,
) -> Option<workspace::OnDisk> {
    match workspace.upload() {
        Ok(on_disk) => Some(on_disk),
        Err(error) => {
            tracing::warn!(%owner, error = %format!("{error:#}"), "the workspace did not ship");
            None
        }
    }
}

/// Makes the runtime at `file` current before its daemon opens it.
///
/// Without an `epoch`, a missing file comes back from the replica at
/// `root` when `restore_missing` is set. Nothing else changes.
///
/// Under an `epoch`, the file records the newest epoch that it opened
/// under. A host that gets its tenant back after a move still holds its own
/// older file. When the replica holds a newer epoch of another host, that
/// file is stale, so it comes back from the replica in full. A newer epoch
/// than this claim, on the file or at the replica, means that another host
/// owns the tenant now: the open fails. Last, the file records `epoch`. The
/// checks follow `check_epoch_stamp` of the autumn-web fleet, which guards
/// the tenant file the same way.
///
/// The files of the `workspace` come back before the runtime. So a stop
/// between the two leaves no runtime file, and the next start does both
/// again.
fn settle_runtime(
    destination: &Arc<dyn ReplicaDestination>,
    root: &str,
    file: &Path,
    workspace: &workspace::Place,
    epoch: Option<u64>,
    restore_missing: bool,
) -> Result<()> {
    if restore_missing && !file.exists() {
        workspace.pull()?;
    }
    let Some(epoch) = epoch else {
        if restore_missing && !file.exists() && restore_missing_file(destination, root, file)? {
            tracing::info!(path = %file.display(), "the runtime came back from the replica");
        }
        return Ok(());
    };
    let stamp = if file.exists() {
        autumn_harvest_sqlite::fleet_epoch::read(file)
            .with_context(|| format!("reading the epoch of {}", file.display()))?
    } else {
        0
    };
    if stamp > epoch {
        bail!(
            "the runtime {} opened under epoch {stamp}, newer than the claim {epoch}",
            file.display()
        );
    }
    if stamp < epoch {
        let newest = destination
            .list(&epochs_prefix(root))
            .map_err(|error| anyhow!("reading the epochs of {root}: {error}"))?
            .iter()
            .filter_map(|marker| parse_epoch_marker_key(root, marker))
            .max();
        if let Some(found) = newest.filter(|newest| *newest > epoch) {
            bail!("epoch {found} took the runtime replica {root}; this host holds {epoch}");
        }
        let stale = file.exists() && newest.is_some_and(|newest| newest > stamp && newest != epoch);
        if stale {
            tracing::warn!(
                path = %file.display(),
                stamp,
                epoch,
                "the runtime is older than its replica; another host held it, so it comes back"
            );
            workspace.pull()?;
            for suffix in ["", "-wal", "-shm"] {
                remove_if_present(&with_suffix(file, suffix))?;
            }
        }
        if (stale || restore_missing)
            && !file.exists()
            && restore_missing_file(destination, root, file)?
        {
            tracing::info!(path = %file.display(), "the runtime came back from the replica");
        }
        // The open creates a missing runtime. The checkpoint stays off, so
        // the replicator stays the one checkpointer.
        autumn_harvest_sqlite::SqliteRuntime::open_replicated(file)
            .and_then(|runtime| runtime.raise_fleet_epoch(epoch))
            .with_context(|| format!("recording epoch {epoch} in {}", file.display()))?;
    }
    Ok(())
}

/// Removes `path`, when it exists.
fn remove_if_present(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).with_context(|| format!("removing {}", path.display())),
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
/// The engine writes a tenant under `<prefix>/fleet/tenant/<owner>/`. This
/// destination writes it under `<prefix>/tenants/<owner>/`, the F1 key, and
/// gives the engine key back in each list. Every other key stays as it is.
pub struct F1Keys {
    inner: Arc<dyn ReplicaDestination>,
    /// `<prefix>/fleet/tenant/`.
    engine: String,
    /// `<prefix>/tenants/`.
    f1: String,
}

impl F1Keys {
    /// The keys of `inner` under `prefix`, with each tenant on its F1 key.
    #[must_use]
    pub fn new(inner: Arc<dyn ReplicaDestination>, prefix: &str) -> Self {
        Self {
            inner,
            engine: format!("{prefix}/{ENGINE_TENANTS}"),
            f1: format!("{prefix}/{F1_TENANTS}"),
        }
    }

    /// The key in `inner` of the engine key `key`.
    fn to_f1(&self, key: &str) -> String {
        key.strip_prefix(self.engine.as_str())
            .map_or_else(|| key.to_owned(), |rest| format!("{}{rest}", self.f1))
    }

    /// The engine key of the key `key` in `inner`.
    fn to_engine(&self, key: &str) -> String {
        key.strip_prefix(self.f1.as_str())
            .map_or_else(|| key.to_owned(), |rest| format!("{}{rest}", self.engine))
    }
}

impl ReplicaDestination for F1Keys {
    fn describe(&self) -> String {
        self.inner.describe()
    }

    fn put(&self, key: &str, body: &[u8]) -> Result<(), DestinationError> {
        self.inner.put(&self.to_f1(key), body)
    }

    fn put_file(&self, key: &str, path: &Path) -> Result<(), DestinationError> {
        self.inner.put_file(&self.to_f1(key), path)
    }

    fn get(&self, key: &str) -> Result<Vec<u8>, DestinationError> {
        self.inner.get(&self.to_f1(key))
    }

    fn get_to_file(&self, key: &str, path: &Path) -> Result<(), DestinationError> {
        self.inner.get_to_file(&self.to_f1(key), path)
    }

    fn list(&self, prefix: &str) -> Result<Vec<String>, DestinationError> {
        let mut found = std::collections::BTreeSet::new();
        found.extend(self.inner.list(&self.to_f1(prefix))?);
        // A prefix above the tenants, such as `littleguy/fleet/`, also
        // covers each tenant on its F1 key.
        if self.engine.starts_with(prefix) {
            found.extend(self.inner.list(&self.f1)?);
        }
        Ok(found
            .iter()
            .map(|key| self.to_engine(key))
            .filter(|key| key.starts_with(prefix))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect())
    }

    fn delete(&self, key: &str) -> Result<(), DestinationError> {
        self.inner.delete(&self.to_f1(key))
    }
}

/// The runtime file of `owner` under `config`, with `db` the database of
/// the owner. [`Durability::open`] opens the tenant at the same place.
///
/// # Errors
///
/// Returns an error when the root is the folder of `db`.
pub fn runtime_path(config: &DurabilityConfig, db: &Path, owner: &OwnerName) -> Result<PathBuf> {
    let root = root_of(config, db);
    check_root(&root, db)?;
    Ok(runtime_of(&root.join(format!("{owner}.db"))))
}

/// Refuses a root that is the folder of `db`. A tenant file there could be
/// a file of the host, such as `lg.db` or `memory.db`.
fn check_root(root: &Path, db: &Path) -> Result<()> {
    if db.parent().is_some_and(|home| same_dir(home, root)) {
        bail!(
            "[durability] root {} is the folder of {}: give the tenant database its own folder",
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
/// without durability cannot open the home at the same time.
#[derive(Debug)]
pub struct HomeLock {
    _lock: HeldLock,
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
    let marker = crate::daemon::moved_marker(old);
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
                "the durable runtime runs; the old runtime stays unused"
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
        crate::paths::private_folder(parent)?;
    }
    // The marker comes first. After a crash, the next start moves the file.
    write_marker(&marker, new)?;
    std::fs::rename(old, new).with_context(|| {
        format!(
            "moving {} to {}: keep the durability root on the file system of the database",
            old.display(),
            new.display()
        )
    })?;
    for suffix in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(with_suffix(old, suffix));
    }
    tracing::info!(old = %old.display(), new = %new.display(), "the runtime moved into the durability root");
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
    // The lock comes before the daemon, so it makes the data folder of a
    // first start.
    crate::paths::private_folder(home)?;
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
    let lock = HeldLock::try_alone(file).map_err(|error| match error {
        std::fs::TryLockError::WouldBlock => {
            anyhow!("another daemon holds the home lock {}", path.display())
        }
        std::fs::TryLockError::Error(error) => {
            anyhow!("locking {} failed: {error}", path.display())
        }
    })?;
    Ok(HomeLock { _lock: lock })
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

/// The directory of the tenant database.
fn root_of(config: &DurabilityConfig, db: &Path) -> PathBuf {
    config
        .root
        .clone()
        .unwrap_or_else(|| db.parent().unwrap_or_else(|| Path::new(".")).join(ROOT_DIR))
}

/// The settings of the `DatabaseFleet` in `root`: tenant mode, the F1 path,
/// no close while idle, and no migration of littleguy files.
fn fleet_config(root: &Path) -> Result<DatabaseFleetConfig> {
    let root = root
        .to_str()
        .with_context(|| format!("the durability root {} is not UTF-8", root.display()))?;
    serde_json::from_value(serde_json::json!({
        "mode": "tenant",
        "root": root,
        "path": TENANT_PATH,
        "create_on_demand": true,
        "idle_close_secs": 0,
    }))
    .context("the settings of the tenant folder")
}

/// The `[replication]` settings of autumn-web for `config`. Only the
/// destination is read from them.
fn replication_config(config: &DurabilityConfig) -> ReplicationConfig {
    let mut settings = ReplicationConfig {
        enabled: true,
        rpo_secs: config.rpo_secs,
        prefix: Some(config.prefix.clone()),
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

/// The settings of the replication. Each database replaces the path. The
/// RPO is `rpo_secs`, so the loop ships every half of it.
fn replication_settings(config: &DurabilityConfig, root: &Path) -> ReplicationSettings {
    let defaults = replication_config(config);
    ReplicationSettings {
        database_path: root.to_path_buf(),
        root: config.prefix.clone(),
        sync_interval: defaults.sync_interval(),
        snapshot_interval: Duration::from_secs(defaults.snapshot_interval_secs.max(1)),
        max_wal_bytes: defaults.max_wal_bytes,
        retention: Duration::from_secs(defaults.retention_hours.max(1).saturating_mul(3600)),
        verify_interval: defaults.verify_interval(),
    }
}

/// How often a runtime file ships a new base snapshot.
///
/// A snapshot reads the whole file, compresses it onto the same disk and
/// uploads it. The runtime file holds each run of `[runs] keep_days`, so it
/// reaches gigabytes. With the hourly default of autumn-web, one agent
/// spent 18 minutes of each hour on a file of 2.6 GB, and each query beside
/// it was slow. The WAL ships every few seconds either way, so a longer
/// interval loses no write. A restore replays up to a day of WAL (ADR
/// `the-runtime-ships-a-daily-snapshot`).
const RUNTIME_SNAPSHOT_EVERY: Duration = Duration::from_hours(24);

/// How large the WAL of a runtime file grows before the replicator empties it.
///
/// The replicator can lose its place in the WAL there: a write lands beside
/// the checkpoint, or a reader blocks it. It then copies the whole file,
/// which is gigabytes. With the 16 MiB of autumn-web, one busy agent made 13
/// such copies in three days. Four times the room makes a quarter of the
/// checkpoints. The steps of `WalSteps` still fold the WAL as it grows (ADR
/// `the-runtime-empties-its-log-less-often`).
const RUNTIME_WAL_BYTES: u64 = 64 << 20;

/// The settings of the replication of a runtime file, from those of the
/// tenant. The caller sets its path and its root.
fn runtime_settings(tenant: &ReplicationSettings) -> ReplicationSettings {
    ReplicationSettings {
        snapshot_interval: RUNTIME_SNAPSHOT_EVERY,
        // A verification restores the whole file. An operator starts it. No
        // timer starts it.
        verify_interval: None,
        max_wal_bytes: tenant.max_wal_bytes.max(RUNTIME_WAL_BYTES),
        ..tenant.clone()
    }
}

#[cfg(test)]
mod tests;
