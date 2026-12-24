//! The release of the slots when the close finds a volume lock busy
//! (issue #366).
//!
//! Each fleet holds `<root>/.fleet-locks/owner.lock` shared. At close, the
//! engine tries once to take that lock alone. It releases the slots only
//! when it gets it, because then no other process serves the volume.
//!
//! A child that this process forks holds a copy of each open lock file
//! until it execs. A child that forks at the moment of the close makes the
//! one try fail. The slots then stay with this host until the lease ends,
//! and a move in zerg waits for that. So this module tries again for
//! [`WAIT`], and releases the slots itself.

use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use autumn_web::db::fleet_ownership::FleetOwnership;

/// The lock file of a fleet below its root, as autumn-web names it.
pub(super) const VOLUME_LOCK: &str = ".fleet-locks/owner.lock";

/// How long the close waits for the volume locks. A child execs in a few
/// milliseconds. A new `lg serve` on this volume holds the lock for longer,
/// and the slots are then its own.
const WAIT: Duration = Duration::from_secs(2);

/// The pause between two tries of a lock.
const RETRY: Duration = Duration::from_millis(20);

/// A volume lock that this process holds alone.
struct Alone(File);

impl Drop for Alone {
    /// Unlocks the file. A close alone does not free the lock while a
    /// forked child holds a copy of the file.
    fn drop(&mut self) {
        if let Err(error) = self.0.unlock() {
            tracing::warn!(%error, "a volume lock did not unlock");
        }
    }
}

/// Releases the slots of `ownership` after the engine skipped the release,
/// once this process holds the volume lock of each root in `roots` alone.
/// Returns whether it released.
///
/// The fleets of `roots` must be closed, their renew loop stopped, and
/// their release votes cast. The fleets must also still exist. The engine
/// keeps the shared lock of a fleet that has unshipped writes or a store
/// call that runs. So the lock proves that the fleet was ready, and a fleet
/// that was not ready lets the lease lapse.
pub(super) async fn release_when_alone(ownership: &FleetOwnership, roots: Vec<PathBuf>) -> bool {
    // An engine release that got no answer from zerg holds nothing now.
    if ownership.held().is_empty() {
        return false;
    }
    let locks = match tokio::task::spawn_blocking(move || lock_all(&roots)).await {
        Ok(Ok(Some(locks))) => locks,
        Ok(Ok(None)) => {
            tracing::info!("the volume lock stays busy; the slots lapse with their lease");
            return false;
        }
        Ok(Err(error)) => {
            tracing::warn!(%error, "the volume lock is not usable; the slots lapse with their lease");
            return false;
        }
        Err(error) => {
            tracing::error!(%error, "the wait for the volume lock did not run");
            return false;
        }
    };
    // The locks stay until the release ends. A new process on this volume
    // claims under the same host name, so it must claim after the release.
    let released = tokio::time::timeout(ownership.renew_interval(), ownership.release_all())
        .await
        .is_ok();
    drop(locks);
    if !released {
        tracing::warn!("zerg did not answer the release; the slots lapse with their lease");
    }
    released
}

/// Takes the volume lock of each root alone, within [`WAIT`] for all of
/// them. `None` when one stays busy.
fn lock_all(roots: &[PathBuf]) -> std::io::Result<Option<Vec<Alone>>> {
    let deadline = Instant::now() + WAIT;
    let mut locks = Vec::with_capacity(roots.len());
    for root in roots {
        match lock_alone(root, deadline)? {
            Some(lock) => locks.push(lock),
            None => return Ok(None),
        }
    }
    Ok(Some(locks))
}

/// Takes the volume lock of `root` alone, with tries until `deadline`.
fn lock_alone(root: &Path, deadline: Instant) -> std::io::Result<Option<Alone>> {
    // The fleet made the file when it took its claim.
    let file = File::options()
        .read(true)
        .write(true)
        .open(root.join(VOLUME_LOCK))?;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Some(Alone(file))),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(RETRY);
            }
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(error)) => return Err(error),
        }
    }
}
