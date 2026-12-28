//! Folds the WAL of a replicated file into the file in small steps (ADR
//! `the-runtime-folds-its-log-in-steps`).
//!
//! The replicator folds the whole WAL at once with
//! `wal_checkpoint(TRUNCATE)`. That call holds the write lock while it
//! copies the pages and syncs the file. On a slow disk with a file of
//! gigabytes it took 11 s to 75 s, and the engine waits only 5 s for the
//! lock. A passive checkpoint copies the same pages and takes no write
//! lock. So this module copies most pages before the replicator comes, and
//! syncs them, and little work is left under the lock.
//!
//! A passive checkpoint must never fold the whole WAL. SQLite then lets the
//! next writer start the WAL again from its first byte. The replicator
//! loses its place, and ships a new copy of the whole file. So a read
//! transaction first pins the end of the WAL. A checkpoint cannot pass a
//! pin. The fold runs only after another commit landed behind the pin, so
//! that commit always stays in the WAL.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::Connection;

/// The bytes of new WAL that make a step.
///
/// The replicator folds at 16 MiB. A smaller step writes a page that
/// changes often more times. A larger one leaves more work under the lock.
pub const STEP_BYTES: u64 = 2 << 20;

/// The header of a WAL file, and the header of each of its frames.
const WAL_HEADER: u64 = 32;
const FRAME_HEADER: u64 = 24;

/// What one step did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Folded {
    /// The frames that the WAL held.
    pub frames: u64,
    /// The frames that are in the main file now, those of older steps
    /// included. Always fewer than `frames`.
    pub folded: u64,
    /// How long the step took, with the sync.
    pub took: Duration,
}

/// The two connections of the steps, and the main file for its sync.
#[derive(Debug)]
struct Open {
    /// Holds the pin: a read transaction while `pinned` is set.
    pin: Connection,
    /// Runs the passive checkpoints, and sees the commits of others.
    side: Connection,
    /// Stays open until the steps end. A close of any handle of the file
    /// drops the POSIX locks that this process holds on it.
    file: File,
    page: u64,
    /// The data version that `side` saw right after the pin.
    pinned: Option<i64>,
}

/// The steps of one file. Its owner calls [`Self::poll`] between the ticks
/// of the replicator, and [`Self::release`] before each tick.
#[derive(Debug)]
pub struct WalSteps {
    db: PathBuf,
    wal: PathBuf,
    open: Option<Open>,
    /// The end of the part of the WAL that is in the main file.
    folded: u64,
}

impl WalSteps {
    /// The steps of the file `db`. It opens nothing yet.
    #[must_use]
    pub fn new(db: &Path) -> Self {
        let mut wal = db.as_os_str().to_owned();
        wal.push("-wal");
        Self {
            db: db.to_path_buf(),
            wal: PathBuf::from(wal),
            open: None,
            folded: 0,
        }
    }

    /// Pins the end of the WAL once a step of new bytes is there, and folds
    /// up to the pin once a later commit landed. Returns what a fold did.
    ///
    /// # Errors
    ///
    /// Returns an error when the file does not open, read or sync. The next
    /// poll starts over on new connections.
    pub fn poll(&mut self) -> rusqlite::Result<Option<Folded>> {
        let done = self.advance();
        if done.is_err() {
            self.open = None;
        }
        done
    }

    fn advance(&mut self) -> rusqlite::Result<Option<Folded>> {
        let pinned = self.open.as_ref().is_some_and(|open| open.pinned.is_some());
        if !pinned {
            let end = std::fs::metadata(&self.wal).map_or(0, |meta| meta.len());
            if end < self.folded {
                // The WAL started over.
                self.folded = 0;
            }
            if end - self.folded < STEP_BYTES {
                return Ok(None);
            }
        }
        let open = match &mut self.open {
            Some(open) => open,
            none => none.insert(Open::new(&self.db)?),
        };
        let Some(seen) = open.pinned else {
            open.pin()?;
            return Ok(None);
        };
        if open.version()? == seen {
            return Ok(None);
        }
        // A pause in the middle of the sync makes the step take the pause.
        let folding = littleguy_core::sprite_hold::busy_soon();
        let step = open.fold()?;
        drop(folding);
        self.folded = WAL_HEADER + step.folded * (open.page + FRAME_HEADER);
        Ok(Some(step))
    }

    /// Lets the pin go. The replicator cannot truncate a WAL that a reader
    /// pins, so this comes before each of its ticks.
    ///
    /// # Errors
    ///
    /// Returns an error when the read does not end. The pin is gone then
    /// too, because its connection closes.
    pub fn release(&mut self) -> rusqlite::Result<()> {
        let done = self.open.as_mut().map_or(Ok(()), Open::unpin);
        if done.is_err() {
            self.open = None;
        }
        done
    }
}

impl Open {
    fn new(db: &Path) -> rusqlite::Result<Self> {
        let pin = crate::connect_shared(db)?;
        let side = crate::connect_shared(db)?;
        let page: u32 = side.query_row("PRAGMA page_size", [], |row| row.get(0))?;
        // Windows syncs only a handle that may write.
        let file = File::options()
            .read(true)
            .write(true)
            .open(db)
            .map_err(|error| io_error(&error))?;
        Ok(Self {
            pin,
            side,
            file,
            page: page.into(),
            pinned: None,
        })
    }

    /// The counter of the commits of other connections.
    fn version(&self) -> rusqlite::Result<i64> {
        self.side
            .query_row("PRAGMA data_version", [], |row| row.get(0))
    }

    /// Pins the end of the WAL. The version comes after the pin. A commit
    /// between the two counts as seen, so the fold waits for one more.
    fn pin(&mut self) -> rusqlite::Result<()> {
        // The first read starts the transaction, not the BEGIN.
        self.pin.execute_batch("BEGIN")?;
        self.pin
            .query_row("PRAGMA schema_version", [], |row| row.get::<_, i64>(0))?;
        self.pinned = Some(self.version()?);
        Ok(())
    }

    fn unpin(&mut self) -> rusqlite::Result<()> {
        if self.pinned.take().is_some() {
            self.pin.execute_batch("ROLLBACK")?;
        }
        Ok(())
    }

    /// Copies the frames up to the pin, lets the pin go, and syncs the
    /// file. A passive checkpoint that ends before the end of the WAL does
    /// not sync the file. Without this sync, the replicator would wait for
    /// all those pages under the write lock.
    fn fold(&mut self) -> rusqlite::Result<Folded> {
        let started = Instant::now();
        let (frames, folded) =
            self.side
                .query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |row| {
                    Ok((row.get::<_, u32>(1)?.into(), row.get::<_, u32>(2)?.into()))
                })?;
        self.unpin()?;
        self.file.sync_data().map_err(|error| io_error(&error))?;
        Ok(Folded {
            frames,
            folded,
            took: started.elapsed(),
        })
    }
}

/// An error of the file system, as the error of a SQLite call.
fn io_error(error: &std::io::Error) -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_IOERR),
        Some(error.to_string()),
    )
}

#[cfg(test)]
mod tests;
