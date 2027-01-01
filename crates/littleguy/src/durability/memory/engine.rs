//! The engine of the memory fleet (ADR `an-idle-memory-takes-no-backup`).
//!
//! The fleet asks for a snapshot of the memory every `rpo_secs`.
//! [`AletheiaDbEngine`] makes a backup of the whole memory for each one, and
//! drops it when the log did not move. [`MemoryEngine`] reads the position
//! of the log first, and gives the kept backup again. On open it checks the restored vector index
//! before returning the handle.

use std::path::{Path, PathBuf};

use autumn_plugin_aletheiadb::fleet::{
    AletheiaDbEngine, IDENTITY_FILE, SNAPSHOT_FILE, SNAPSHOT_LSN_FILE,
};
use autumn_plugin_aletheiadb::{AletheiaDb, AletheiaDbError};
use autumn_web::db::fleet::FleetError;
use autumn_web::db::fleet_engine::{FleetEngine, ShipMode};
use autumn_web::fleet_layout::FleetDbKey;
use autumn_web::lock::FencingToken;
use littleguy_core::memory_ship::reuses;

/// The error of a copy of the kept backup.
fn failed(error: &impl std::fmt::Display) -> FleetError {
    FleetError::Io {
        op: "copy the kept memory backup",
        detail: error.to_string(),
    }
}

/// [`AletheiaDbEngine`] with no backup of a memory that did not change.
#[derive(Debug)]
pub struct MemoryEngine(AletheiaDbEngine);

impl MemoryEngine {
    /// The memory engine on `inner`.
    pub(super) const fn new(inner: AletheiaDbEngine) -> Self {
        Self(inner)
    }
}

/// The position of the log when the kept backup of the memory directory
/// `dir` started, or `None` when no whole backup is there.
fn kept_position(dir: &Path) -> Option<u64> {
    if !dir.join(SNAPSHOT_FILE).is_file() {
        return None;
    }
    std::fs::read_to_string(dir.join(SNAPSHOT_LSN_FILE))
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// Copies the kept backup of the memory directory `from` into the new
/// directory `to`, as [`AletheiaDbEngine`] does after a backup.
fn copy_kept(from: &Path, to: &Path) -> std::io::Result<Vec<PathBuf>> {
    crate::system::private_dir().recursive(true).create(to)?;
    [IDENTITY_FILE, SNAPSHOT_FILE, SNAPSHOT_LSN_FILE]
        .into_iter()
        .map(|name| {
            let target = to.join(name);
            std::fs::copy(from.join(name), &target).map(|_| target)
        })
        .collect()
}

impl FleetEngine for MemoryEngine {
    type Handle = AletheiaDb;

    async fn open(
        &self,
        key: &FleetDbKey,
        path: &Path,
        epoch: Option<FencingToken>,
    ) -> Result<AletheiaDb, FleetError> {
        let db = self.0.open(key, path, epoch).await?;
        // Fail before the fleet caches the handle: the caller can then
        // set damaged index files aside and retry the open.
        littleguy_stores::aletheia::ready_on_fleet(&db)
            .await
            .map_err(|error| FleetError::Io {
                op: "open the memory vector index",
                detail: error.to_string(),
            })?;
        Ok(db)
    }

    fn close(&self, handle: &AletheiaDb) {
        self.0.close(handle);
    }

    fn in_use(&self, handle: &AletheiaDb) -> bool {
        self.0.in_use(handle)
    }

    /// The kept backup when it holds each entry of the log, or a new one.
    ///
    /// A commit takes its position as it goes into the log. So a write that
    /// is on its way, and one that failed halfway, both move the position,
    /// and the inner engine takes the backup or refuses it.
    async fn snapshot(
        &self,
        handle: &AletheiaDb,
        path: &Path,
        dir: &Path,
    ) -> Result<Vec<PathBuf>, FleetError> {
        // A closed memory gives no position. The inner engine then copies the
        // kept files.
        let position = handle
            .with_engine("backup_position", |engine| {
                Ok::<_, AletheiaDbError>(engine.stats().wal.current_lsn)
            })
            .await
            .ok();
        let (Some(position), Some(name)) = (position, path.file_name()) else {
            return self.0.snapshot(handle, path, dir).await;
        };
        let (from, to) = (path.to_path_buf(), dir.join(name));
        let copied = tokio::task::spawn_blocking(move || {
            reuses(position, kept_position(&from)).then(|| copy_kept(&from, &to))
        })
        .await
        .map_err(|error| failed(&error))?;
        match copied {
            Some(files) => files.map_err(|error| failed(&error)),
            None => self.0.snapshot(handle, path, dir).await,
        }
    }

    fn remove(&self, key: &FleetDbKey, path: &Path) -> Result<bool, FleetError> {
        self.0.remove(key, path)
    }

    fn resident_bytes(&self, handle: &AletheiaDb) -> u64 {
        FleetEngine::resident_bytes(&self.0, handle)
    }

    fn ship_mode(&self) -> ShipMode {
        self.0.ship_mode()
    }

    fn exists(&self, path: &Path) -> bool {
        self.0.exists(path)
    }

    fn sidecars(&self, path: &Path) -> Vec<PathBuf> {
        self.0.sidecars(path)
    }

    fn epoch_stamp(&self, key: &FleetDbKey, path: &Path) -> Result<Option<u64>, FleetError> {
        self.0.epoch_stamp(key, path)
    }
}
