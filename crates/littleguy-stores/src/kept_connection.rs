//! One connection that stays open between two calls.
//!
//! A new connection reads and parses the whole schema of its file at its
//! first statement, and starts with an empty page cache. A call that takes
//! the kept connection does neither. The reads of the runtime database and
//! the calls of the stores on a tenant database both keep one (ADRs
//! `the-owner-reads-keep-a-connection` and
//! `the-stores-keep-a-connection`).

use std::sync::{Mutex, MutexGuard, PoisonError};

use rusqlite::Connection;

/// The connection that a file keeps between two calls.
///
/// A call takes it and gives it back at its end. No lock is held during a
/// call, so a slow one makes no other call wait: a call that finds the
/// connection taken opens its own. One connection stays at most.
#[derive(Debug, Default)]
pub struct KeptConnection(Mutex<Kept>);

/// The connection between two calls.
#[derive(Debug, Default)]
struct Kept {
    conn: Option<Connection>,
    /// Whether no connection may stay after its call.
    closed: bool,
}

impl KeptConnection {
    fn kept(&self) -> MutexGuard<'_, Kept> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether a connection waits for the next call.
    #[cfg(test)]
    pub(crate) fn stays(&self) -> bool {
        self.kept().conn.is_some()
    }

    /// Takes the kept connection. `None` when another call has it, or none
    /// stayed.
    pub(crate) fn take(&self) -> Option<Connection> {
        self.kept().conn.take()
    }

    /// Keeps `conn` for the next call, unless one is kept already or this
    /// is closed. Then it closes, after the lock.
    pub(crate) fn give_back(&self, conn: Connection) {
        let spare = {
            let mut kept = self.kept();
            if kept.closed || kept.conn.is_some() {
                Some(conn)
            } else {
                kept.conn = Some(conn);
                None
            }
        };
        drop(spare);
    }

    /// Closes the kept connection, for good. A later call opens its own
    /// connection, and none stays.
    pub(crate) fn close(&self) {
        let conn = {
            let mut kept = self.kept();
            kept.closed = true;
            kept.conn.take()
        };
        drop(conn);
    }
}
