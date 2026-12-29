//! A lock of a file that ends when its holder drops it.
//!
//! A close alone does not end a file lock. A child process has a copy of
//! each open file from its fork until its exec, and the lock stays while one
//! copy is open. So a process that spawns a child on one thread, and drops a
//! lock on another, can find its own lock still held. An unlock ends the
//! lock for every copy.

use std::fs::{File, TryLockError};

/// A file that this process locked. The drop unlocks it.
#[derive(Debug)]
pub struct HeldLock(File);

impl HeldLock {
    /// Locks `file` alone, with no wait.
    ///
    /// # Errors
    ///
    /// Returns [`TryLockError::WouldBlock`] when another holder has the
    /// lock, or the error of the file system.
    pub fn try_alone(file: File) -> Result<Self, TryLockError> {
        file.try_lock()?;
        Ok(Self(file))
    }

    /// Locks `file` alone, and waits for each other holder.
    ///
    /// # Errors
    ///
    /// Returns the error of the file system.
    pub fn alone(file: File) -> std::io::Result<Self> {
        file.lock()?;
        Ok(Self(file))
    }

    /// Locks `file` with each other shared holder, and waits for a holder
    /// that has it alone.
    ///
    /// # Errors
    ///
    /// Returns the error of the file system.
    pub fn shared(file: File) -> std::io::Result<Self> {
        file.lock_shared()?;
        Ok(Self(file))
    }
}

impl Drop for HeldLock {
    fn drop(&mut self) {
        if let Err(error) = self.0.unlock() {
            tracing::warn!(%error, "a file lock did not unlock");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(path: &std::path::Path) -> File {
        File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)
            .unwrap()
    }

    /// The copy stands for the one that a child has between its fork and
    /// its exec.
    #[test]
    fn a_dropped_lock_is_free_while_a_copy_of_its_file_is_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.lock");
        for take in [
            |file| HeldLock::try_alone(file).unwrap(),
            |file| HeldLock::alone(file).unwrap(),
            |file| HeldLock::shared(file).unwrap(),
        ] {
            let file = open(&path);
            let copy = file.try_clone().unwrap();
            let held = take(file);
            assert!(HeldLock::try_alone(open(&path)).is_err(), "it is held");
            drop(held);
            HeldLock::try_alone(open(&path)).unwrap();
            drop(copy);
        }
    }
}
