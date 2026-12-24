//! The San Mateo store of the OAuth connections, in SQLite. Feature
//! `oauth`.
//!
//! A tenant database of a fleet has one checkpointer, the replicator (ADR
//! 0017). So no store connection may checkpoint the file. The published
//! `san-mateo-sqlite` store takes a connection factory since 0.3.0
//! ([`SqliteStore::with_connector`]). This module gives it a factory that
//! turns the checkpoint off and attaches the SQL profile. The store opens
//! a connection per operation, and drops it at the end.
//!
//! A store connection never checkpoints on close, also in the file of one
//! agent. There the automatic checkpoint of SQLite folds the WAL in, after
//! a commit that passes its size. So the rows can be in the WAL file, and
//! a copy of the store takes the `-wal` file too.
//!
//! [`SanMateoStore::import`] moves the rows of `san-mateo.db` into a tenant
//! database once. Each secret stays sealed under `LG_SAN_MATEO_KEY`, so the
//! tenant file and its replica hold no plain token or client secret.

use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusqlite::Connection;
use san_mateo::{Error, Result};
use san_mateo_sqlite::SqliteStore;

#[cfg(test)]
mod tests;

/// The tables that a move copies, parents first. The move leaves out the
/// leases of the old process and the migration log, which the new store
/// writes itself.
///
/// The used assertions move too. Without them, an assertion that the old
/// file saw could work again on the new store until it expires.
pub const TABLES: [&str; 14] = [
    "sm_integrations",
    "sm_connections",
    "sm_connect_sessions",
    "sm_oauth_sessions",
    "sm_records",
    "sm_sync_states",
    "sm_api_keys",
    "sm_environment_states",
    "sm_grants",
    "sm_grant_calls",
    "sm_mcp_auth_requests",
    "sm_mcp_refresh_families",
    "sm_mcp_refresh_tokens",
    "sm_assertion_uses",
];

/// The tables of the schema that a move does not copy.
///
/// Triggers on `sm_connections` fill `sm_connection_routes`, so the copy of
/// each connection writes its routes. A copy of the routes would repeat them.
pub const NOT_MOVED: [&str; 3] = ["sm_leases", "sm_schema_migrations", "sm_connection_routes"];

/// The table of the one grant that lg mints. San Mateo keeps only a hash
/// of a grant token, so lg keeps the token here, sealed. A move leaves the
/// row behind: the next start then mints a new grant.
const GRANT_TABLE: &str = "CREATE TABLE IF NOT EXISTS lg_grant (\
     id INTEGER PRIMARY KEY CHECK (id = 1), sealed TEXT NOT NULL) STRICT";

/// Opens one connection to the store file.
type Connect = dyn Fn() -> rusqlite::Result<Connection> + Send + Sync;

/// A San Mateo store in SQLite: the published [`SqliteStore`], and the
/// move of an old file.
///
/// It dereferences to the [`SqliteStore`], so each `Store` operation is a
/// call on it. A clone shares the store of the original.
#[derive(Clone)]
pub struct SanMateoStore {
    store: SqliteStore,
    connect: Arc<Connect>,
}

impl std::fmt::Debug for SanMateoStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SanMateoStore").finish_non_exhaustive()
    }
}

impl Deref for SanMateoStore {
    type Target = SqliteStore;

    fn deref(&self) -> &SqliteStore {
        &self.store
    }
}

/// Maps a database error. The message stays in the store error, which the
/// API does not show to callers.
fn db(e: impl std::fmt::Display) -> Error {
    Error::Store(format!("sqlite: {e}"))
}

impl SanMateoStore {
    /// Opens or makes the file at `path`, the store of one agent, and puts
    /// it in WAL mode. Call [`Self::migrate`] before the first use.
    ///
    /// # Errors
    ///
    /// [`Error::Store`] when SQLite cannot open the file.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let conn = Connection::open(&path).map_err(db)?;
        let mode: String = conn
            .pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get(0))
            .map_err(db)?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(db(format!("the journal mode is {mode}, not wal")));
        }
        drop(conn);
        Ok(Self::with(move || profiled(Connection::open(&path)?)))
    }

    /// Opens the store in the shared file at `path`, the tenant database
    /// of a fleet. Each operation opens its own connection with the
    /// checkpoint off ([`crate::connect_shared`]). Call [`Self::migrate`]
    /// before the first use.
    ///
    /// # Errors
    ///
    /// [`Error::Store`] when the file does not exist or does not open.
    pub fn open_shared(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        drop(crate::connect_shared(&path).map_err(db)?);
        Ok(Self::with(move || profiled(crate::connect_shared(&path)?)))
    }

    fn with(connect: impl Fn() -> rusqlite::Result<Connection> + Send + Sync + 'static) -> Self {
        let connect: Arc<Connect> = Arc::new(connect);
        let factory = Arc::clone(&connect);
        Self {
            store: SqliteStore::with_connector(move || factory()),
            connect,
        }
    }

    /// The store, for `SanMateo::builder().store(..)`.
    #[must_use]
    pub fn sqlite(&self) -> SqliteStore {
        self.store.clone()
    }

    /// Runs `f` on a connection of its own, on the blocking thread pool.
    /// The step runs beside the store, so `f` must not hold a write
    /// transaction longer than one statement needs.
    pub(crate) async fn run<T, E, F>(&self, f: F) -> Result<T>
    where
        T: Send + 'static,
        E: std::fmt::Display,
        F: FnOnce(&mut Connection) -> std::result::Result<T, E> + Send + 'static,
    {
        let connect = Arc::clone(&self.connect);
        tokio::task::spawn_blocking(move || {
            let mut conn = connect().map_err(db)?;
            conn.busy_timeout(crate::BUSY_TIMEOUT).map_err(db)?;
            conn.pragma_update(None, "foreign_keys", true).map_err(db)?;
            f(&mut conn).map_err(db)
        })
        .await
        .map_err(db)?
    }

    /// The sealed token of the grant of lg, when one is kept (ADR
    /// `calls-through-a-grant`).
    ///
    /// # Errors
    ///
    /// [`Error::Store`] when the read fails.
    pub async fn kept_grant(&self) -> Result<Option<String>> {
        use rusqlite::OptionalExtension as _;
        self.run(|c| {
            c.execute_batch(GRANT_TABLE)?;
            c.query_row("SELECT sealed FROM lg_grant WHERE id = 1", [], |r| r.get(0))
                .optional()
        })
        .await
    }

    /// Keeps `sealed`, the sealed token of the grant of lg, in place of the
    /// one before it.
    ///
    /// # Errors
    ///
    /// [`Error::Store`] when the write fails.
    pub async fn keep_grant(&self, sealed: String) -> Result<()> {
        self.run(move |c| {
            c.execute_batch(GRANT_TABLE)?;
            c.execute(
                "INSERT INTO lg_grant (id, sealed) VALUES (1, ?1) \
                 ON CONFLICT (id) DO UPDATE SET sealed = excluded.sealed",
                [sealed],
            )
            .map(drop)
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
        if !self.run(|c| crate::tables_empty(c, &TABLES)).await? {
            return Ok(false);
        }
        migrate_old(old).await?;
        let old: PathBuf = old.to_path_buf();
        self.run(move |c| crate::import_tables(c, &old, &TABLES))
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
        self.run(move |c| crate::holds_rows(c, &old, &TABLES)).await
    }
}

/// Attaches the SQL profile to a store connection, so `/sql` shows the
/// statements of the OAuth store.
fn profiled(mut conn: Connection) -> rusqlite::Result<Connection> {
    crate::sql_profile::global().attach(&mut conn, crate::sql_profile::DbName::OAuth)?;
    Ok(conn)
}

/// Brings the file at `old` up to the current schema, so that it has each
/// table of [`TABLES`].
async fn migrate_old(old: &Path) -> Result<()> {
    let store = SanMateoStore::open(old)?;
    store.migrate().await?;
    Ok(())
}
