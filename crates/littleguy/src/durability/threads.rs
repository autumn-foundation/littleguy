//! The runtime files of the side threads in the replica (ADR
//! `a-littleguy-has-side-threads`).
//!
//! Each side thread has a runtime file of its own. It ships under the
//! replica of its owner, as the runtime of the main chat does, but only
//! while a turn holds it open. The close of a turn ships the last frames.
//! The files of the thread ship beside it (ADR
//! `the-workspace-ships-to-the-replica`).
//! Without this, a new host would know the threads and lose what they said.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use anyhow::{Context as _, Result, anyhow, bail};
use autumn_web::db::fleet_replication::replica_root;
use autumn_web::replication::{ReplicaDestination, ReplicationSettings};
use littleguy_core::OwnerName;

use super::{
    Durability, Fence, RuntimeShipper, runtime_settings, settle_runtime, start_shipper, workspace,
};
use crate::subthreads::Files;

/// The replica of the thread files of one owner.
struct ThreadFiles {
    destination: Arc<dyn ReplicaDestination>,
    settings: ReplicationSettings,
    /// The part of each replica key before the folder of the thread.
    root: String,
    epoch: Option<u64>,
    fence: Fence,
    owner: OwnerName,
    restore_missing: bool,
    /// The database of the main chat. The house keys live beside it.
    home: PathBuf,
}

impl std::fmt::Debug for ThreadFiles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ThreadFiles")
            .field("root", &self.root)
            .finish_non_exhaustive()
    }
}

/// A shipper that ships the last frames and ends when it drops.
struct Shipping(Option<RuntimeShipper>);

impl Drop for Shipping {
    fn drop(&mut self) {
        let Some(shipper) = self.0.take() else {
            return;
        };
        shipper.stop.store(true, Ordering::Release);
        if shipper.thread.join().is_err() {
            tracing::error!(owner = %shipper.owner, "the shipper of a side thread did not end cleanly");
        }
    }
}

impl ThreadFiles {
    /// The replica root of the thread folder `folder`.
    fn root_of(&self, folder: &str) -> String {
        format!("{}/threads/{folder}", self.root)
    }

    /// Where the files of the thread folder `folder` live and ship. They
    /// are beside `file`, the runtime of the thread.
    fn workspace(&self, folder: &str, file: &Path) -> workspace::Place {
        workspace::Place::new(Arc::clone(&self.destination), &self.root, &self.home)
            .of_thread(&self.root_of(folder), file)
    }
}

impl Files for ThreadFiles {
    fn settle(&self, folder: &str, file: &Path) -> Result<()> {
        settle_runtime(
            &self.destination,
            &self.root_of(folder),
            file,
            &self.workspace(folder, file),
            self.epoch,
            self.restore_missing,
        )?;
        if file.exists() {
            crate::paths::close_database(file)?;
        }
        Ok(())
    }

    fn ship(&self, folder: &str, file: &Path) -> Result<Box<dyn Send>> {
        let settings = ReplicationSettings {
            database_path: file.to_path_buf(),
            root: self.root_of(folder),
            ..runtime_settings(&self.settings)
        };
        let shipper = start_shipper(
            settings,
            &self.destination,
            self.epoch,
            &self.fence,
            &self.owner,
            self.workspace(folder, file),
            super::Shipped {
                replica: super::THREAD,
                copied: None,
                hold: super::ship_hold::ShipHold::default(),
            },
        )?;
        Ok(Box::new(Shipping(Some(shipper))))
    }

    fn ship_workspace(&self, folder: &str, file: &Path) -> Result<()> {
        if let Some(why) = self.fence.reason() {
            bail!("this host does not own the tenant now: {why}");
        }
        // A pause in the middle of a ship cuts its upload (issue #289).
        let _shipping = littleguy_core::sprite_hold::busy_soon();
        // It deletes nothing, so it can run beside the shipper of a turn.
        workspace::Shipper::new(self.workspace(folder, file))
            .upload()
            .map(drop)
    }
}

impl Durability {
    /// The replica of the runtime files of the side threads.
    ///
    /// # Errors
    ///
    /// Returns an error when the tenant closed.
    pub fn subthread_files(&self) -> Result<Arc<dyn Files>> {
        let tenant = self
            .tenant()
            .ok_or_else(|| anyhow!("the tenant database is closed"))
            .context("the side threads have no replica")?;
        Ok(Arc::new(ThreadFiles {
            destination: Arc::clone(&self.destination),
            settings: self.settings.clone(),
            root: replica_root(&self.prefix, &tenant.key),
            epoch: tenant.epoch,
            fence: self.fence.clone(),
            owner: tenant.owner.clone(),
            restore_missing: self.restore_missing,
            home: self.db.clone(),
        }))
    }
}
