//! The San Mateo store of the OAuth connections, in SQLite. Feature
//! `oauth`.
//!
//! The published `san-mateo-sqlite` 0.2.0 keeps one connection open for
//! its whole life. A tenant database of a fleet cannot allow that, because
//! the replicator is its one checkpointer (ADR 0017). So
//! [`SanMateoStore::open_shared`] runs the same SQL on a connection per
//! call, with the checkpoint off. The tables, the migrations and the sealed
//! values do not change.
//!
//! [`SanMateoStore::import`] moves the rows of `san-mateo.db` into a tenant
//! database once. Each secret stays sealed under `LG_SAN_MATEO_KEY`, so the
//! tenant file and its replica hold no plain token or client secret.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use rusqlite::Connection;
use san_mateo::{Error, Result};

mod rows;
mod sql;
#[cfg(test)]
mod tests;

/// The tables that a move copies, parents first. The move leaves out the
/// leases of the old process and the migration log, which the new store
/// writes itself.
pub const TABLES: [&str; 6] = [
    "sm_integrations",
    "sm_connections",
    "sm_connect_sessions",
    "sm_oauth_sessions",
    "sm_records",
    "sm_sync_states",
];

/// The tables of the schema that a move does not copy.
pub const NOT_MOVED: [&str; 2] = ["sm_leases", "sm_schema_migrations"];

/// Where the connection of a call comes from.
enum Source {
    /// One connection for the life of the store.
    Held(Connection),
    /// A file that another part keeps open and checkpoints. Each call opens
    /// its own connection, and closes it before it returns.
    Shared(PathBuf),
}

/// A San Mateo store in SQLite.
///
/// A clone shares the source of the original. The calls of one store run
/// one after the other.
#[derive(Clone)]
pub struct SanMateoStore {
    source: Arc<Mutex<Source>>,
}

impl std::fmt::Debug for SanMateoStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SanMateoStore").finish_non_exhaustive()
    }
}

/// Maps a database error. The message stays in the store error, which the
/// API does not show to callers.
fn db(e: impl std::fmt::Display) -> Error {
    Error::Store(format!("sqlite: {e}"))
}

impl SanMateoStore {
    /// Opens or makes the file at `path` in WAL mode, and holds one
    /// connection to it. Call [`Self::migrate`] before the first use.
    ///
    /// # Errors
    ///
    /// [`Error::Store`] when SQLite cannot open the file.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let mut conn = Connection::open(path).map_err(db)?;
        crate::sql_profile::global()
            .attach(&mut conn, crate::sql_profile::DbName::OAuth)
            .map_err(db)?;
        conn.busy_timeout(crate::BUSY_TIMEOUT).map_err(db)?;
        conn.pragma_update(None, "foreign_keys", true).map_err(db)?;
        let mode: String = conn
            .pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get(0))
            .map_err(db)?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(db(format!("the journal mode is {mode}, not wal")));
        }
        Ok(Self::from_source(Source::Held(conn)))
    }

    /// Opens the store in the shared file at `path`, the tenant database
    /// of a fleet. Each call opens its own connection with the checkpoint
    /// off ([`crate::connect_shared`]). Call [`Self::migrate`] before the
    /// first use.
    ///
    /// # Errors
    ///
    /// [`Error::Store`] when the file does not exist or does not open.
    pub fn open_shared(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        drop(connect(&path).map_err(db)?);
        Ok(Self::from_source(Source::Shared(path)))
    }

    fn from_source(source: Source) -> Self {
        Self {
            source: Arc::new(Mutex::new(source)),
        }
    }

    /// Runs `f` with a connection, on the blocking thread pool.
    ///
    /// The function is not `async`, so `#[track_caller]` sees the
    /// operation that calls it. The profile records that call site.
    #[track_caller]
    pub(crate) fn run<T, F>(&self, f: F) -> impl Future<Output = Result<T>> + use<T, F>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> rusqlite::Result<T> + Send + 'static,
    {
        self.call(f)
    }

    /// [`Self::run`] for a step whose error is not a SQLite error.
    #[track_caller]
    fn call<T, E, F>(&self, f: F) -> impl Future<Output = Result<T>> + use<T, E, F>
    where
        T: Send + 'static,
        E: std::fmt::Display,
        F: FnOnce(&mut Connection) -> std::result::Result<T, E> + Send + 'static,
    {
        let source = Arc::clone(&self.source);
        let site = std::panic::Location::caller();
        async move {
            tokio::task::spawn_blocking(move || {
                // A panic in `f` drops its transaction, which rolls back. So the
                // source stays usable after a poisoned lock.
                let profiler = crate::sql_profile::global();
                let name = crate::sql_profile::DbName::OAuth;
                let asked = std::time::Instant::now();
                let mut source = source.lock().unwrap_or_else(PoisonError::into_inner);
                let waited = asked.elapsed();
                match &mut *source {
                    Source::Held(conn) => profiler.run(name, site, waited, conn, f).map_err(db),
                    Source::Shared(path) => {
                        let mut conn = connect(path).map_err(db)?;
                        profiler.attach(&mut conn, name).map_err(db)?;
                        profiler.run(name, site, waited, &mut conn, f).map_err(db)
                    }
                }
            })
            .await
            .map_err(db)?
        }
    }

    /// Applies the migrations of `san-mateo-sqlite` that are not applied
    /// yet. Returns the versions that it applied.
    ///
    /// # Errors
    ///
    /// [`Error::Store`] when a migration fails.
    pub async fn migrate(&self) -> Result<Vec<&'static str>> {
        self.run(|c| {
            let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS sm_schema_migrations \
                 (version TEXT PRIMARY KEY NOT NULL, applied_at INTEGER NOT NULL) STRICT",
            )?;
            let applied: Vec<String> = tx
                .prepare("SELECT version FROM sm_schema_migrations")?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            let mut done = Vec::new();
            for (version, sql) in san_mateo_sqlite::MIGRATIONS {
                if applied.iter().any(|a| a == version) {
                    continue;
                }
                tx.execute_batch(sql)?;
                tx.execute(
                    "INSERT INTO sm_schema_migrations (version, applied_at) VALUES (?1, ?2)",
                    rusqlite::params![version, chrono::Utc::now().timestamp_micros()],
                )?;
                done.push(*version);
            }
            tx.commit()?;
            Ok(done)
        })
        .await
    }

    /// Copies each row of [`TABLES`] in the file at `old` into this store,
    /// when this store holds none yet. Returns whether it copied.
    ///
    /// The copy runs in one transaction. A failure copies no row. The
    /// values stay sealed, so the copy needs no key.
    ///
    /// # Errors
    ///
    /// [`Error::Store`] when `old` does not open, or the copy fails.
    pub async fn import(&self, old: &Path) -> Result<bool> {
        // A store with rows takes nothing, so it does not open `old`.
        if !self.call(|c| crate::tables_empty(c, &TABLES)).await? {
            return Ok(false);
        }
        migrate_old(old).await?;
        let old = old.to_path_buf();
        self.call(move |c| crate::import_tables(c, &old, &TABLES))
            .await
    }

    /// Whether this store holds each row of [`TABLES`] in the file at
    /// `old`, with the same values. It finds a move that a crash stopped
    /// before the rename of `old`. It only reads `old`.
    ///
    /// # Errors
    ///
    /// [`Error::Store`] when `old` does not open, a table is missing, or the
    /// compare fails.
    pub async fn holds(&self, old: &Path) -> Result<bool> {
        let old = old.to_path_buf();
        self.call(move |c| crate::holds_rows(c, &old, &TABLES))
            .await
    }
}

/// Brings the file at `old` up to the current schema, so that it has each
/// table of [`TABLES`].
async fn migrate_old(old: &Path) -> Result<()> {
    let store = SanMateoStore::open(old)?;
    store.migrate().await?;
    Ok(())
}

/// A connection to the shared file at `path`: the checkpoint off, and the
/// foreign keys on. SQLite checks the keys only when a connection turns
/// them on, and the schema cascades a delete through them.
fn connect(path: &Path) -> rusqlite::Result<Connection> {
    let conn = crate::connect_shared(path)?;
    conn.pragma_update(None, "foreign_keys", true)?;
    Ok(conn)
}
