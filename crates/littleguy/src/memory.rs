//! The memory of the assistant and its nightly consolidation.
//!
//! The assistant keeps notes in two memory blocks, `memory` and `user`. A
//! run reads them once, at its start, and edits them with the `memory`
//! tool. Each op that ends adds one episode to a log. A consolidation pass
//! reads the new episodes, asks the model for facts, and adds each fact to
//! the `memory` block.
//!
//! The notes and the log live in the AletheiaDB directory
//! `memory.aletheia` beside `lg.db`, with the `aletheia` feature (ADR
//! 0047). The first start there moves the memory rows of `memory.db` into
//! it. With `[durability]`, the directory lives on the memory fleet of the
//! tenant and ships with it (ADR `aletheiadb-memory-is-durable`).
//! `[memory] backend = "sqlite"` keeps the rows in `memory.db`
//! (`littleguy-stores`), so the runtime stays the one writer of `lg.db`.
//! With `[durability]`, they live in the tenant database of the owner
//! instead (ADR 0017). The first start with durability moves the rows of
//! `memory.db` into it. An
//! engine schedule in `lg.db` starts the pass each night. The daemon tick
//! fires it, so a pass runs only while the daemon runs. After a gap the
//! schedule fires once, then counts on from then.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use autumn_harvest::policy::Schedule;
use autumn_harvest_agent::consolidate;
use autumn_harvest_agent::consolidate_all::CONSOLIDATE_ALL_WORKFLOW_NAME;
use autumn_harvest_agent::{
    AgentHarness, AgentMemory, AgentProfile, ConsolidateAll, EpisodeSettings,
};
use autumn_harvest_sqlite::{SqliteError, SqliteRuntime};
use littleguy_core::MemoryConfig;
#[cfg(any(feature = "aletheia", test))]
use littleguy_core::{Config, MemoryBackend};
use littleguy_stores::SqliteStores;

/// The file name of the memory store, beside the database.
pub const MEMORY_FILE: &str = "memory.db";

/// The memory store beside the database `db`.
#[must_use]
pub fn path_for(db: &Path) -> PathBuf {
    db.parent()
        .unwrap_or_else(|| Path::new("."))
        .join(MEMORY_FILE)
}

/// The name that `memory.db` takes once its rows moved into a tenant
/// database. The file stays, so an owner can go back.
pub const IMPORTED_FILE: &str = "memory.db.imported";

/// Opens the memory store: in the durable `tenant` database, or beside
/// `db`.
///
/// With durability, the rows of `memory.db` move into an empty tenant database
/// once. The old file then takes the name [`IMPORTED_FILE`]. When a crash
/// stopped a move after the copy, the next open finds the rows in the
/// tenant database and renames the old file then.
///
/// # Errors
///
/// Returns an error when a file does not open, or the move fails.
pub fn open(db: &Path, tenant: Option<&Path>) -> Result<Arc<SqliteStores>> {
    let Some(tenant) = tenant else {
        let path = path_for(db);
        crate::paths::private_database(&path)?;
        return Ok(Arc::new(
            SqliteStores::open(&path).with_context(|| format!("opening {}", path.display()))?,
        ));
    };
    let stores = SqliteStores::open_shared(tenant)
        .with_context(|| format!("opening the stores in {}", tenant.display()))?;
    let old = path_for(db);
    if old.exists() {
        let moved = stores.import(&old).with_context(|| {
            format!(
                "moving {} into the tenant database. Repair the file or move it away, then start again",
                old.display()
            )
        })?;
        if moved {
            crate::paths::retire(&old, IMPORTED_FILE)?;
            tracing::info!(from = %old.display(), "the memory moved into the tenant database");
        } else if stores.holds(&old).unwrap_or_else(|error| {
            // The tenant holds a memory, so the daemon does not need the
            // file. A file that does not read stays, and the start goes on.
            tracing::warn!(%error, file = %old.display(), "the daemon cannot read this file");
            false
        }) {
            // A crash stopped an earlier move after the copy.
            crate::paths::retire(&old, IMPORTED_FILE)?;
            tracing::info!(from = %old.display(), "an earlier move of the memory is complete");
        } else {
            tracing::warn!(
                file = %old.display(),
                "the tenant database already holds a memory, so the daemon does not read this file"
            );
        }
    }
    Ok(Arc::new(stores))
}

/// The store of the memory blocks and the episode log.
#[derive(Debug, Clone)]
pub enum Stores {
    /// `memory.db`, or the durable tenant database.
    Sqlite(Arc<SqliteStores>),
    /// The AletheiaDB directory `memory.aletheia` (ADR 0047), and the
    /// SQLite stores that keep the record of each entry that leaves a
    /// block (ADR `memory-makes-room`).
    #[cfg(feature = "aletheia")]
    Aletheia(
        Arc<littleguy_stores::aletheia::AletheiaStores>,
        Arc<SqliteStores>,
    ),
}

impl Stores {
    /// The store of the memory blocks, to read them.
    #[cfg(feature = "fact-overwrite")]
    #[must_use]
    pub fn store(&self) -> Arc<dyn autumn_harvest_agent::memory::MemoryStore> {
        match self {
            Self::Sqlite(stores) => stores.clone(),
            #[cfg(feature = "aletheia")]
            Self::Aletheia(stores, _) => stores.clone(),
        }
    }
}

impl Stores {
    /// The SQLite stores that keep the record beside the memory: the marks
    /// of the episodes and the held entries (ADR
    /// `outside-text-is-held-apart`).
    #[cfg(feature = "held-memory")]
    #[must_use]
    pub fn record(&self) -> Arc<SqliteStores> {
        match self {
            Self::Sqlite(stores) => Arc::clone(stores),
            #[cfg(feature = "aletheia")]
            Self::Aletheia(_, log) => Arc::clone(log),
        }
    }

    /// Removes the entry of `block` that is equal to `text`. A longer entry
    /// that contains `text` stays.
    ///
    /// # Errors
    ///
    /// Returns a refusal when no entry is equal to `text`, or the error of
    /// the store.
    #[cfg(feature = "fact-conflicts")]
    pub fn remove_whole<'a>(
        &'a self,
        scope: &'a autumn_harvest_agent::memory::MemoryScope,
        block: &'a str,
        text: &'a str,
        key: &'a autumn_harvest_agent::memory::EditKey,
    ) -> autumn_harvest_agent::model::BoxFuture<
        'a,
        Result<autumn_harvest_agent::memory::MemoryBlock, autumn_harvest_agent::AgentError>,
    > {
        match self {
            Self::Sqlite(stores) => Box::pin(std::future::ready(
                stores.remove_whole(scope, block, text, key),
            )),
            #[cfg(feature = "aletheia")]
            Self::Aletheia(stores, _) => Box::pin(stores.remove_whole(scope, block, text, key)),
        }
    }
}

/// A hook that reads each consolidation pass before the model answers it.
pub trait PassNote: Send + Sync + std::fmt::Debug {
    /// Reads the request of a pass.
    #[cfg_attr(
        not(feature = "fact-overwrite"),
        expect(dead_code, reason = "only the keyed model reads a pass")
    )]
    fn note(&self, request: &autumn_harvest_agent::ChatRequest);
}

/// The parts that hold a write from outside text apart (ADR
/// `outside-text-is-held-apart`).
#[cfg(feature = "held-memory")]
pub type HeldParts = crate::held::Parts;

/// A build without the feature holds no write.
#[cfg(not(feature = "held-memory"))]
pub type HeldParts = std::convert::Infallible;

/// The pass hook of `held`.
#[cfg(feature = "held-memory")]
#[must_use]
pub fn pass_notes(held: Option<&HeldParts>) -> Option<Arc<dyn PassNote>> {
    held.map(crate::held::Parts::notes)
}

/// A build without the feature reads no pass.
#[cfg(not(feature = "held-memory"))]
#[must_use]
pub fn pass_notes(_held: Option<&HeldParts>) -> Option<Arc<dyn PassNote>> {
    None
}

/// The memory scope of the assistant of `owner`, as the engine names it:
/// `agent:<kind>/<owner>`. The episodes live in `<scope>:episodes`.
#[cfg(any(
    feature = "aletheia",
    feature = "fact-overwrite",
    all(test, feature = "reversibility", feature = "notes")
))]
#[must_use]
pub fn assistant_scope(owner: &str) -> autumn_harvest_agent::memory::MemoryScope {
    autumn_harvest_agent::memory::MemoryScope::new(format!(
        "agent:{}/{owner}",
        littleguy_core::ASSISTANT_KIND
    ))
}

/// The store that `config` asks for. With no `backend`, a build with the
/// `aletheia` feature takes AletheiaDB, with or without `[durability]`
/// (ADR `aletheiadb-memory-is-durable`). A build without it takes SQLite.
/// Only a build with `aletheia` has a choice to make, and the tests check
/// both builds.
#[cfg(any(feature = "aletheia", test))]
#[must_use]
pub fn backend(config: &Config) -> MemoryBackend {
    config
        .memory
        .backend
        .unwrap_or(if cfg!(feature = "aletheia") {
            MemoryBackend::Aletheia
        } else {
            MemoryBackend::Sqlite
        })
}

/// The AletheiaDB data directory of the owner of `db`: `memory.aletheia`
/// beside it, or the data directory of the durable memory when `config`
/// has a `[durability]` (ADR `aletheiadb-memory-is-durable`).
#[cfg(feature = "aletheia")]
#[must_use]
pub fn directory(config: Option<&Config>, db: &Path) -> PathBuf {
    #[cfg(feature = "durability")]
    if let Some(config) = config
        && let Some(section) = &config.durability
    {
        return crate::durability::memory_path(section, db, &config.owner)
            .join(crate::durability::DATA_DIR);
    }
    let _ = config;
    littleguy_stores::aletheia::path_for(db)
}

/// The directories whose move to new embeddings can run in a start: the one
/// of [`directory`], and first `memory.aletheia` beside `db` while the
/// durable memory holds nothing. [`move_into_fleet`] settles a move there
/// before it takes the directory. After that, nothing opens the old one, so
/// a journal that it left says nothing about the start.
#[cfg(feature = "aletheia")]
#[must_use]
pub fn start_directories(config: &Config, db: &Path) -> Vec<PathBuf> {
    let data = directory(Some(config), db);
    #[cfg(feature = "durability")]
    {
        let old = littleguy_stores::aletheia::path_for(db);
        let taken = data.parent().is_some_and(crate::durability::memory_exists);
        if old != data && !taken {
            return vec![old, data];
        }
    }
    vec![data]
}

/// Gives the harness the stores, and the agents of `db` a directory, so the
/// consolidation dispatcher finds the assistant.
#[must_use]
pub fn harness(
    harness: AgentHarness,
    stores: Stores,
    db: &Path,
    held: Option<HeldParts>,
    zone: &str,
) -> AgentHarness {
    let (memory, episodes) = stack(stores, held, zone);
    harness
        .memory(memory)
        .episodes(episodes)
        .directory(Arc::new(autumn_harvest_agent::sqlite::Directory::open(db)))
}

/// The memory store below the hold: a write here is never held. An owner
/// keep writes here (ADR `outside-text-is-held-apart`).
///
/// It does not tidy an edit (issue #241). The hold keeps the tidy edit with
/// the full text of its entry. When that entry changes, the keep must fail.
#[cfg(feature = "held-memory")]
#[must_use]
pub fn written(stores: &Stores, zone: &str) -> Arc<dyn autumn_harvest_agent::memory::MemoryStore> {
    match stores {
        Stores::Sqlite(stores) => superseding(recorded(stores.clone(), stores), stores, zone),
        #[cfg(feature = "aletheia")]
        Stores::Aletheia(stores, log) => superseding(recorded(stores.clone(), log), log, zone),
    }
}

/// The memory store below [`crate::facts::Superseding`]: an edit keeps its
/// text and its date, and replaces only what it names. A restore of an end
/// writes here (issue 331).
#[cfg(feature = "fact-conflicts")]
#[must_use]
pub fn undated(stores: &Stores) -> Arc<dyn autumn_harvest_agent::memory::MemoryStore> {
    match stores {
        Stores::Sqlite(stores) => recorded(stores.clone(), stores),
        #[cfg(feature = "aletheia")]
        Stores::Aletheia(stores, log) => recorded(stores.clone(), log),
    }
}

/// The memory and the episode stores of the harness. The hold wraps the
/// memory store, and [`crate::tidy`] wraps the hold, so the hold sees the
/// tidy edit.
fn stack(
    stores: Stores,
    held: Option<HeldParts>,
    zone: &str,
) -> (
    Arc<dyn autumn_harvest_agent::memory::MemoryStore>,
    Arc<dyn autumn_harvest_agent::episode::EpisodeStore>,
) {
    // Each arm builds both stores. A build without `aletheia` has one arm,
    // and a match that only takes the stores out fails clippy there.
    let (memory, episodes): (
        Arc<dyn autumn_harvest_agent::memory::MemoryStore>,
        Arc<dyn autumn_harvest_agent::episode::EpisodeStore>,
    ) = match stores {
        Stores::Sqlite(stores) => (
            superseding(recorded(stores.clone(), &stores), &stores, zone),
            stores,
        ),
        #[cfg(feature = "aletheia")]
        Stores::Aletheia(stores, log) => (
            superseding(recorded(stores.clone(), &log), &log, zone),
            stores,
        ),
    };
    let (memory, episodes) = holding(memory, episodes, held);
    (crate::tidy::wrap(memory), episodes)
}

/// `memory` and `episodes` with each write from outside text held apart
/// (ADR `outside-text-is-held-apart`).
#[cfg(feature = "held-memory")]
fn holding(
    memory: Arc<dyn autumn_harvest_agent::memory::MemoryStore>,
    episodes: Arc<dyn autumn_harvest_agent::episode::EpisodeStore>,
    held: Option<HeldParts>,
) -> (
    Arc<dyn autumn_harvest_agent::memory::MemoryStore>,
    Arc<dyn autumn_harvest_agent::episode::EpisodeStore>,
) {
    match held {
        Some(parts) => parts.wrap(memory, episodes),
        None => (memory, episodes),
    }
}

/// A build without the feature holds no write.
#[cfg(not(feature = "held-memory"))]
fn holding(
    memory: Arc<dyn autumn_harvest_agent::memory::MemoryStore>,
    episodes: Arc<dyn autumn_harvest_agent::episode::EpisodeStore>,
    _held: Option<HeldParts>,
) -> (
    Arc<dyn autumn_harvest_agent::memory::MemoryStore>,
    Arc<dyn autumn_harvest_agent::episode::EpisodeStore>,
) {
    (memory, episodes)
}

/// `memory`, in which a newer fact replaces the older one of its subject
/// and relation (ADR `a-newer-fact-replaces-the-older`). It wraps the
/// record, so the record keeps each fact that a newer one replaces.
///
/// With the `fact-conflicts` feature, it also dates each entry in the zone
/// `zone` and keeps the backlog of the conflict check in `log` (ADR
/// `a-fact-ends-what-it-makes-false`).
#[cfg(feature = "fact-overwrite")]
fn superseding(
    memory: Arc<dyn autumn_harvest_agent::memory::MemoryStore>,
    log: &Arc<SqliteStores>,
    zone: &str,
) -> Arc<dyn autumn_harvest_agent::memory::MemoryStore> {
    if cfg!(feature = "fact-conflicts") {
        let zone = jiff::tz::TimeZone::get(zone).unwrap_or(jiff::tz::TimeZone::UTC);
        crate::facts::wrap_dated(
            memory,
            crate::facts::Dating {
                zone,
                record: Arc::clone(log),
            },
        )
    } else {
        crate::facts::wrap_store(memory)
    }
}

/// A build without the feature adds each fact as it comes.
#[cfg(not(feature = "fact-overwrite"))]
fn superseding(
    memory: Arc<dyn autumn_harvest_agent::memory::MemoryStore>,
    _log: &Arc<SqliteStores>,
    _zone: &str,
) -> Arc<dyn autumn_harvest_agent::memory::MemoryStore> {
    memory
}

/// `memory`, with a record in `log` of each entry that leaves a block
/// (ADR `memory-makes-room`).
#[cfg(feature = "memory-cleanup")]
fn recorded(
    memory: Arc<dyn autumn_harvest_agent::memory::MemoryStore>,
    log: &Arc<SqliteStores>,
) -> Arc<dyn autumn_harvest_agent::memory::MemoryStore> {
    Arc::new(crate::cleanup::Recorded::new(memory, Arc::clone(log)))
}

/// A build without the clean-up keeps no record.
#[cfg(not(feature = "memory-cleanup"))]
fn recorded(
    memory: Arc<dyn autumn_harvest_agent::memory::MemoryStore>,
    _log: &Arc<SqliteStores>,
) -> Arc<dyn autumn_harvest_agent::memory::MemoryStore> {
    memory
}

/// The embedder of `config`: the endpoint of `[memory.embeddings]`, or the
/// local hashing embedder. `key` reads the bearer token by its name.
///
/// # Errors
///
/// Returns an error when the section names an endpoint and this build has
/// no `openai` feature, or the house key that it names is not set.
#[cfg(feature = "aletheia")]
pub fn embedder(
    config: &MemoryConfig,
    key: impl Fn(&str) -> Option<String>,
) -> Result<Arc<dyn littleguy_core::embed::Embedder>> {
    let Some(section) = &config.embeddings else {
        return Ok(Arc::new(littleguy_core::embed::HashingEmbedder::default()));
    };
    let token = match &section.key_env {
        Some(name) => Some(key(name).filter(|value| !value.trim().is_empty()).with_context(|| {
            format!("memory.embeddings.key_env names {name}, and neither the house keys nor the environment set it")
        })?),
        None => None,
    };
    #[cfg(feature = "openai")]
    {
        Ok(Arc::new(littleguy_models::OpenAiEmbedder::new(
            section.url.clone(),
            section.model.clone(),
            section.dimensions,
            token,
        )))
    }
    #[cfg(not(feature = "openai"))]
    {
        let _ = token;
        anyhow::bail!(crate::features::missing("[memory.embeddings]", "openai"))
    }
}

/// Opens the AletheiaDB store beside `db`. The first start moves the memory
/// rows of `memory.db` into it once, and the rows stay in `memory.db`. The
/// nodes that wait for a vector wait for [`fill_forever`], so the open does
/// not call the embedder.
///
/// # Errors
///
/// Returns an error when another process holds the directory, it holds
/// vectors of other dimensions, or the move fails.
#[cfg(feature = "aletheia")]
pub async fn open_aletheia(
    db: &Path,
    config: &MemoryConfig,
    key: impl Fn(&str) -> Option<String>,
) -> Result<Arc<littleguy_stores::aletheia::AletheiaStores>> {
    use littleguy_stores::aletheia::{self, AletheiaStores};
    let dir = aletheia::path_for(db);
    crate::paths::private_store_folder(&dir)?;
    let stores = AletheiaStores::open(&dir, embedder(config, key)?, config.history)
        .await
        .with_context(|| format!("opening {}", dir.display()))?;
    // The open settles a move first, so the folder it made or promoted is
    // private only now.
    crate::paths::private_store_folder(&dir)?;
    let old = path_for(db);
    // The rows stay in the file after the move, so it stays private too.
    crate::paths::close_database(&old)?;
    let rows = if old.exists() {
        Some(SqliteStores::open(&old).with_context(|| format!("opening {}", old.display()))?)
    } else {
        None
    };
    import_once(&stores, rows.as_ref(), &old, &dir).await?;
    Ok(Arc::new(stores))
}

/// What [`import_once`] found and did.
#[cfg(feature = "aletheia")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Moved {
    /// The rows of the source moved in now.
    Now,
    /// No source: the store is marked, and nothing moved.
    Marked,
    /// The move ran before, and the source is gone or did not change.
    Same,
    /// The move ran before, and the source changed since. The store does
    /// not read the change.
    Changed,
    /// The move ran before this check existed. The store keeps the digest
    /// of the source as it is now.
    Baseline,
    /// The source does not read, so the check did not run.
    Unchecked,
}

/// Moves the memory rows of `source` into `stores` the first time, and
/// marks the store imported. With no `source`, it only marks it. `from` and
/// `to` name the two places for the log.
///
/// The store keeps a digest of the rows that it moved. Each later start
/// compares that digest with `source` (issue 130). When the owner edits
/// the memory on `backend = "sqlite"` after the move, the digests differ.
/// The store does not read the edit, so each start logs a warning. The
/// check only warns: when it fails, the start goes on.
#[cfg(feature = "aletheia")]
async fn import_once(
    stores: &littleguy_stores::aletheia::AletheiaStores,
    source: Option<&SqliteStores>,
    from: &Path,
    to: &Path,
) -> Result<Moved> {
    if stores.imported().await? {
        return Ok(match compare(stores, source, from).await {
            Ok(moved) => moved,
            Err(error) => {
                tracing::warn!(
                    error = %format!("{error:#}"),
                    file = %from.display(),
                    "the check of the memory rows of this file failed, and the start goes on"
                );
                Moved::Unchecked
            }
        });
    }
    let Some(source) = source else {
        stores.mark_imported().await?;
        stores
            .set_moved_digest(littleguy_stores::EMPTY_MEMORY_DIGEST)
            .await?;
        return Ok(Moved::Marked);
    };
    let digest = source.memory_digest()?;
    let rows = source.memory_rows()?;
    let imported = stores.import(rows).await.with_context(|| {
        format!(
            "moving the memory rows of {} into AletheiaDB",
            from.display()
        )
    })?;
    if imported {
        tracing::info!(from = %from.display(), to = %to.display(), "the memory moved into AletheiaDB");
    }
    stores.set_moved_digest(&digest).await?;
    Ok(Moved::Now)
}

/// Compares the digest of `source` with the digest that `stores` kept at
/// the move. With no `source`, nothing waits unread. A store with no
/// digest takes the digest of `source` as its baseline.
#[cfg(feature = "aletheia")]
async fn compare(
    stores: &littleguy_stores::aletheia::AletheiaStores,
    source: Option<&SqliteStores>,
    from: &Path,
) -> Result<Moved> {
    let digest = match source {
        Some(source) => source.memory_digest()?,
        None => littleguy_stores::EMPTY_MEMORY_DIGEST.to_owned(),
    };
    Ok(match stores.moved_digest().await? {
        None => {
            stores.set_moved_digest(&digest).await?;
            Moved::Baseline
        }
        Some(kept) if kept == digest || source.is_none() => Moved::Same,
        Some(_) => {
            tracing::warn!(
                file = %from.display(),
                "the memory rows of this file changed after the move into AletheiaDB. \
                 AletheiaDB does not read the change. To use it, set backend = \"sqlite\""
            );
            Moved::Changed
        }
    })
}

/// Opens the AletheiaDB store of the owner on the memory fleet of
/// `durability` (ADR `aletheiadb-memory-is-durable`).
///
/// - A `memory.aletheia` beside `db` moves into the fleet the first time,
///   when the fleet holds no memory of the owner yet.
/// - A move to new embeddings in flight settles before the open.
/// - A missing directory comes back from the replica, when the config asks.
/// - Other dimensions close the memory, move it to the new length, and open
///   it again.
/// - The first open imports the memory rows of the tenant database, where
///   a durable owner kept them before. The rows stay there.
///
/// # Errors
///
/// Returns an error when the tenant closed, the embedder is not usable, a
/// move fails, or the directory does not restore or open.
#[cfg(all(feature = "aletheia", feature = "durability"))]
pub async fn open_aletheia_durable(
    durability: &crate::durability::Durability,
    db: &Path,
    config: &MemoryConfig,
    key: impl Fn(&str) -> Option<String>,
) -> Result<Arc<littleguy_stores::aletheia::AletheiaStores>> {
    open_durable_with(durability, db, config.history, embedder(config, key)?).await
}

/// [`open_aletheia_durable`] with `embedder`, and `history` snapshots of the
/// temporal vector index.
#[cfg(all(feature = "aletheia", feature = "durability"))]
async fn open_durable_with(
    durability: &crate::durability::Durability,
    db: &Path,
    history: usize,
    embedder: Arc<dyn littleguy_core::embed::Embedder>,
) -> Result<Arc<littleguy_stores::aletheia::AletheiaStores>> {
    use littleguy_stores::aletheia::{self, AletheiaStores, OpenError};
    let dir = durability.memory_path()?;
    let data = dir.join(crate::durability::DATA_DIR);
    move_into_fleet(&aletheia::path_for(db), &dir, &data, &embedder).await?;
    // A crash between two steps of a move can leave no `data/`, only the
    // checked copy beside it. The settle promotes it, so it runs before the
    // fleet looks for `data/`. With no journal it does nothing.
    AletheiaStores::settle(&data, &embedder).await?;
    if history == 0 && data.exists() {
        AletheiaStores::forget_history(&data)?;
    }
    let stores = match open_on_fleet(durability, &embedder, history, &data).await? {
        Err(OpenError::Dimensions { stored, .. }) => {
            durability.close_memory().await;
            AletheiaStores::move_dimensions(&data, &embedder, stored).await?;
            crate::durability::forget_backup(&dir)?;
            open_on_fleet(durability, &embedder, history, &data).await??
        }
        opened => opened?,
    };
    let tenant = durability
        .tenant()
        .context("the tenant database is closed")?
        .path()
        .to_path_buf();
    // The first durable start moves the rows of `memory.db` into the
    // tenant here, before the import reads it. The daemon opens the same
    // stores later, and the move runs once.
    let rows = open(db, Some(&tenant))?;
    import_once(&stores, Some(&*rows), &tenant, &dir).await?;
    Ok(Arc::new(stores))
}

/// Opens the memory on the fleet of `durability`, and runs the store on
/// it. The outer error is a failed open. The inner one is a failed check
/// of the store, such as other dimensions.
#[cfg(all(feature = "aletheia", feature = "durability"))]
async fn open_on_fleet(
    durability: &crate::durability::Durability,
    embedder: &Arc<dyn littleguy_core::embed::Embedder>,
    history: usize,
    data: &Path,
) -> Result<Result<littleguy_stores::aletheia::AletheiaStores, littleguy_stores::aletheia::OpenError>>
{
    use littleguy_stores::aletheia::{self, AletheiaStores};
    let template = aletheia::fleet_template(embedder.dimensions(), history);
    // A daemon that died in a save can leave vector files that do not
    // agree. The engine refuses them at each open.
    AletheiaStores::drop_unordered(data)?;
    let opened = match durability.open_memory(template.clone()).await {
        Ok(opened) => opened,
        // A directory that records other settings of the temporal vector
        // index fails the open, and so do damaged vector index files. Both
        // are derived data, so the open sets them aside once and tries again.
        // Files that another handle has open are not ours to change.
        Err(error) if data.exists() && !aletheia::says_locked(&format!("{error:#}")) => {
            if let Some(other) = AletheiaStores::other_dimensions(data, embedder).await {
                return Ok(Err(other));
            }
            tracing::info!(error = %format!("{error:#}"), "the memory opens again without its vector index files");
            AletheiaStores::set_index_aside(data)?;
            durability.open_memory(template).await?
        }
        Err(error) => return Err(error),
    };
    Ok(AletheiaStores::on_fleet(
        opened.db,
        &opened.data,
        Arc::clone(embedder),
        history,
        opened.open_millis,
    )
    .await)
}

/// Moves the memory directory `old` beside `lg.db` into `data`, the data
/// directory of the durable memory `dir`, the first time: when the fleet
/// holds neither a directory nor a backup of the owner. A move to new
/// embeddings in flight settles first, before the check for `old`: a crash
/// between two steps of a move can leave no `old`, only its checked copy
/// beside it. Returns whether it moved.
///
/// # Errors
///
/// Returns an error when the move to new embeddings stops, or the rename
/// fails, for example across two disks.
#[cfg(all(feature = "aletheia", feature = "durability"))]
async fn move_into_fleet(
    old: &Path,
    dir: &Path,
    data: &Path,
    embedder: &Arc<dyn littleguy_core::embed::Embedder>,
) -> Result<bool> {
    // The fleet holds the memory, so the directory beside lg.db stays as
    // it is.
    if crate::durability::memory_exists(dir) {
        return Ok(false);
    }
    littleguy_stores::aletheia::AletheiaStores::settle(old, embedder).await?;
    if !old.is_dir() {
        return Ok(false);
    }
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    std::fs::rename(old, data).with_context(|| {
        format!(
            "moving {} to {}. Put the durability root on the disk of the database, or move the folder by hand",
            old.display(),
            data.display()
        )
    })?;
    tracing::info!(from = %old.display(), to = %data.display(), "the memory directory moved into the durable memory");
    Ok(true)
}

/// How often the background fill looks for nodes that wait for a vector.
#[cfg(feature = "aletheia")]
pub const FILL_EVERY: std::time::Duration = std::time::Duration::from_mins(5);

/// Fills the vectors that wait, at the start and then every
/// [`FILL_EVERY`], for as long as the daemon runs (ADR
/// `embeddings-fill-in-the-background`). It never blocks a read or a
/// write of the memory. A failed pass only logs, and the next tick tries
/// again.
#[cfg(feature = "aletheia")]
pub async fn fill_forever(stores: Arc<littleguy_stores::aletheia::AletheiaStores>) {
    let mut ticker = tokio::time::interval(FILL_EVERY);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        ticker.tick().await;
        // A pause in the middle of a pass froze its read, and the read
        // timed out at the next wake (issue #289).
        crate::sprite_task::while_busy(fill_once(&stores)).await;
    }
}

/// Runs one pass of the fill. A failed pass only logs, and the next pass
/// tries again.
#[cfg(feature = "aletheia")]
pub async fn fill_once(stores: &littleguy_stores::aletheia::AletheiaStores) {
    let settings = littleguy_stores::aletheia::reembed::Settings::default();
    if let Err(error) = stores.fill(&settings).await {
        tracing::warn!(%error, "the vectors that wait fill at the next pass");
    }
}

/// Links the facts and episodes that wait for their entities, once (ADR
/// `memory-is-an-entity-graph`). A failed pass only logs: the next start
/// tries again, and a recall answers meanwhile with fewer graph hits.
#[cfg(feature = "entity-graph")]
pub async fn link_entities(stores: Arc<littleguy_stores::aletheia::AletheiaStores>) {
    match stores.link_entities().await {
        Ok(0) => {}
        Ok(linked) => tracing::info!(linked, "the memory linked the entities of older facts"),
        Err(error) => tracing::warn!(%error, "the entities of older facts link at the next start"),
    }
}

/// The state of the move of the memory directory `dir` to new embeddings,
/// as text or as the JSON of its journal (ADR
/// memory-moves-to-new-embeddings).
///
/// # Errors
///
/// Returns an error when the journal does not read or decode.
#[cfg(feature = "aletheia")]
pub fn move_status(dir: &Path, json: bool) -> Result<String> {
    use littleguy_core::reembed::Phase;
    use littleguy_stores::aletheia::reembed;
    let Some(journal) = reembed::status(dir)? else {
        return Ok(if json {
            String::from("null")
        } else {
            format!("{} has never moved to new embeddings", dir.display())
        });
    };
    if json {
        return Ok(serde_json::to_string_pretty(&journal)?);
    }
    let backup = dir.with_file_name(&journal.backup);
    let mut lines = vec![format!("{} -> {}", journal.from, journal.to)];
    lines.push(match journal.phase {
        Phase::Copying => String::from("copying the memory"),
        Phase::Embedding => format!(
            "taking the old vectors off {} nodes of the copy",
            journal.total
        ),
        Phase::Ready => String::from("checked; switching to the new directory"),
        Phase::Done if journal.rolled_back => {
            String::from("rolled back: the memory kept its old embeddings")
        }
        Phase::Done => format!(
            "done: {} nodes wait for new vectors, which fill in the background \
             (`lg memory` shows the fill); the old memory is at {}",
            journal.waiting.unwrap_or(journal.done),
            backup.display()
        ),
    });
    if let Some(error) = &journal.error {
        lines.push(format!("stopped: {error}"));
    }
    Ok(lines.join("\n"))
}

/// Keeps the memory of the assistant in the store, and an episode log that
/// the scheduled pass reads.
///
/// `model` names the harness model of each pass, such as the batch model
/// (ADR `unhurried-turns-go-by-batch`). `None` takes the profile model.
#[must_use]
pub fn profile(profile: AgentProfile, config: &MemoryConfig, model: Option<&str>) -> AgentProfile {
    let mut episodes = EpisodeSettings::default();
    episodes.model = model.map(str::to_owned);
    // A batch that fits the output cap of a pass (ADR 0030).
    episodes.max_pass_episodes = config.pass_episodes;
    // A pass goes with no cap unless `[memory] pass_tokens` sets one (ADR
    // 0034). The engine takes the cap as a setting since 0.11.
    episodes.max_pass_output_tokens = config.pass_tokens;
    profile.memory(AgentMemory::Store).episodes(episodes)
}

/// Puts the consolidation schedule in the runtime, or takes it out when
/// `config` keeps no memory.
///
/// # Errors
///
/// Returns an error when the schedule does not validate, for example a bad
/// cron field or an unknown time zone, or the runtime cannot write it.
pub fn schedule(rt: &mut SqliteRuntime, config: &MemoryConfig) -> Result<()> {
    if !config.enabled {
        return match rt.delete_schedule(CONSOLIDATE_ALL_WORKFLOW_NAME) {
            Ok(()) | Err(SqliteError::ScheduleNotFound(_)) => Ok(()),
            Err(error) => Err(error.into()),
        };
    }
    let when = Schedule::CronInTimezone {
        expr: config.consolidate.clone(),
        tz: config.timezone.clone(),
    };
    let schedule = consolidate::schedule(when, &ConsolidateAll::new())?;
    rt.upsert_schedule(&schedule).with_context(|| {
        format!(
            "memory.consolidate `{}` in `{}` is not a schedule",
            config.consolidate, config.timezone
        )
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An owner keep sends the full text of the entry that the hold saw.
    /// When that entry changed, the keep fails. The store below the hold
    /// does not read `old` again (issue #241).
    #[cfg(feature = "held-memory")]
    #[tokio::test]
    async fn an_owner_keep_does_not_read_old_again() {
        use autumn_harvest_agent::memory::{EditKey, MemoryOp, MemoryScope, MemoryStore};
        let scope = MemoryScope::new("agent:assistant/mark");
        let raw = Arc::new(SqliteStores::open_in_memory().unwrap());
        // An entry from before the fix keeps its dash. Then a later edit
        // changes it, while a remove of the old text waits in the hold.
        for (key, op) in [
            (
                "a",
                MemoryOp::Add {
                    block: "memory".into(),
                    text: "- prefers tea".into(),
                },
            ),
            (
                "b",
                MemoryOp::Replace {
                    block: "memory".into(),
                    old: "- prefers tea".into(),
                    text: "prefers tea".into(),
                },
            ),
        ] {
            raw.apply(&scope, op, &EditKey::new(key)).await.unwrap();
        }
        let keep = MemoryOp::Remove {
            block: "memory".into(),
            old: "- prefers tea".into(),
        };
        let store = written(&Stores::Sqlite(Arc::clone(&raw)), "UTC");
        assert!(store.apply(&scope, keep, &EditKey::new("k")).await.is_err());
        let entries = raw
            .load(&scope)
            .await
            .unwrap()
            .into_iter()
            .find(|block| block.label == "memory")
            .unwrap()
            .entries;
        assert_eq!(entries, ["prefers tea"]);
    }

    /// Issue #241: the stack of the harness keeps a list item with no dash,
    /// and finds the entry of a padded `old`.
    #[tokio::test]
    async fn the_memory_stack_tidies_each_edit() {
        use autumn_harvest_agent::memory::{EditKey, MemoryOp, MemoryScope, MemoryStore};
        async fn memory(store: &dyn MemoryStore, scope: &MemoryScope) -> Vec<String> {
            store
                .load(scope)
                .await
                .unwrap()
                .into_iter()
                .find(|block| block.label == "memory")
                .unwrap()
                .entries
        }
        let scope = MemoryScope::new("agent:assistant/mark");
        let sqlite = Stores::Sqlite(Arc::new(SqliteStores::open_in_memory().unwrap()));
        let stores = vec![stack(sqlite, None, "UTC").0];
        for (n, store) in (1..).zip(stores) {
            // With `fact-conflicts`, each entry ends with its date.
            let entry = format!("fact {n} a");
            for (key, text) in [("a", format!("- {entry}")), ("b", format!("fact {n}0 b"))] {
                let op = MemoryOp::Add {
                    block: "memory".into(),
                    text,
                };
                store
                    .apply(&scope, op, &EditKey::new(format!("{n}{key}")))
                    .await
                    .unwrap();
            }
            let held = memory(store.as_ref(), &scope).await;
            assert!(held.iter().any(|e| e.starts_with(&entry)), "{held:?}");
            assert!(held.iter().all(|e| !e.starts_with('-')), "{held:?}");
            let op = MemoryOp::Remove {
                block: "memory".into(),
                old: format!("fact {n} "),
            };
            store
                .apply(&scope, op, &EditKey::new(format!("{n}r")))
                .await
                .unwrap();
            let held = memory(store.as_ref(), &scope).await;
            assert!(!held.iter().any(|e| e.starts_with(&entry)), "{held:?}");
            assert!(held.iter().any(|e| e.starts_with(&format!("fact {n}0 b"))));
        }
    }

    /// A tenant file in WAL mode that another connection keeps open, as
    /// the replicator does.
    fn tenant(path: &Path) -> rusqlite::Connection {
        let conn = rusqlite::Connection::open(path).unwrap();
        conn.query_row("PRAGMA journal_mode = wal", [], |_| Ok(()))
            .unwrap();
        conn.execute_batch("CREATE TABLE keeper (x INTEGER)")
            .unwrap();
        conn
    }

    /// AletheiaDB is the default memory. The rows of an older daemon stay in
    /// `memory.db`, so a start takes that file back from the other users.
    #[cfg(unix)]
    #[cfg(feature = "aletheia")]
    #[tokio::test]
    async fn a_start_on_aletheia_takes_back_an_open_memory_db() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        drop(open(&db, None).unwrap());
        let old = path_for(&db);
        std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o644)).unwrap();
        let stores = open_aletheia(&db, &MemoryConfig::default(), |_| None)
            .await
            .unwrap();
        let mode = std::fs::metadata(&old).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        drop(stores);
    }

    #[cfg(feature = "aletheia")]
    #[tokio::test]
    async fn the_first_start_moves_memory_db_into_aletheia_once() {
        use autumn_harvest_agent::memory::{EditKey, MemoryOp, MemoryScope, MemoryStore};
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let scope = MemoryScope::new("agent:assistant/mark");
        let add = |text: &str| MemoryOp::Add {
            block: "memory".into(),
            text: text.into(),
        };
        {
            let old = open(&db, None).unwrap();
            old.apply(&scope, add("Mark likes tea"), &EditKey::new("k1"))
                .await
                .unwrap();
        }
        let config = MemoryConfig::default();
        let entries = |blocks: Vec<autumn_harvest_agent::memory::MemoryBlock>| {
            blocks
                .into_iter()
                .find(|b| b.label == "memory")
                .map(|b| b.entries)
                .unwrap_or_default()
        };
        {
            let stores = open_aletheia(&db, &config, |_| None).await.unwrap();
            let blocks = MemoryStore::load(&*stores, &scope).await.unwrap();
            assert_eq!(entries(blocks), vec![String::from("Mark likes tea")]);
            stores
                .apply(&scope, add("Mark lives in Porto"), &EditKey::new("k2"))
                .await
                .unwrap();
        }
        // A row that memory.db gains later does not move: the move ran once.
        {
            let old = open(&db, None).unwrap();
            old.apply(&scope, add("stale"), &EditKey::new("k3"))
                .await
                .unwrap();
        }
        let stores = open_aletheia(&db, &config, |_| None).await.unwrap();
        let blocks = MemoryStore::load(&*stores, &scope).await.unwrap();
        assert_eq!(
            entries(blocks),
            vec![
                String::from("Mark likes tea"),
                String::from("Mark lives in Porto")
            ]
        );
        assert!(
            path_for(&db).exists(),
            "memory.db stays, so an owner can go back"
        );
    }

    /// A memory op that adds `text` to the `memory` block.
    #[cfg(feature = "aletheia")]
    fn add_op(text: &str) -> autumn_harvest_agent::memory::MemoryOp {
        autumn_harvest_agent::memory::MemoryOp::Add {
            block: "memory".into(),
            text: text.into(),
        }
    }

    /// The `memory.db` and the AletheiaDB store beside `db`.
    #[cfg(feature = "aletheia")]
    async fn both(
        db: &Path,
    ) -> (
        Arc<SqliteStores>,
        littleguy_stores::aletheia::AletheiaStores,
    ) {
        let sqlite = open(db, None).unwrap();
        let dir = littleguy_stores::aletheia::path_for(db);
        let embedder = Arc::new(littleguy_core::embed::HashingEmbedder::new(16));
        let stores = littleguy_stores::aletheia::AletheiaStores::open(&dir, embedder, 0)
            .await
            .unwrap();
        (sqlite, stores)
    }

    /// Issue 130: an edit on the sqlite backend after the move is named at
    /// the next AletheiaDB start, and is not read.
    #[cfg(feature = "aletheia")]
    #[tokio::test]
    async fn a_change_of_memory_db_after_the_move_is_named() {
        use autumn_harvest_agent::memory::{EditKey, MemoryScope, MemoryStore};
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let (sqlite, stores) = both(&db).await;
        let scope = MemoryScope::new("agent:assistant/mark");
        sqlite
            .apply(&scope, add_op("A"), &EditKey::new("k1"))
            .await
            .unwrap();
        let (from, to) = (path_for(&db), dir.path().join("memory.aletheia"));
        let moved = || import_once(&stores, Some(&*sqlite), &from, &to);
        assert_eq!(moved().await.unwrap(), Moved::Now);
        assert_eq!(moved().await.unwrap(), Moved::Same);
        // The owner goes back to `backend = "sqlite"` and adds C there.
        sqlite
            .apply(&scope, add_op("C"), &EditKey::new("k2"))
            .await
            .unwrap();
        assert_eq!(moved().await.unwrap(), Moved::Changed);
        assert_eq!(
            moved().await.unwrap(),
            Moved::Changed,
            "each start names the change"
        );
        let blocks = MemoryStore::load(&stores, &scope).await.unwrap();
        let memory = blocks.into_iter().find(|b| b.label == "memory").unwrap();
        assert_eq!(memory.entries, vec![String::from("A")]);
    }

    /// Issue 130: a store that moved before the check takes the digest of
    /// the source as its baseline, and names no change.
    #[cfg(feature = "aletheia")]
    #[tokio::test]
    async fn a_move_from_before_the_check_takes_a_baseline() {
        use autumn_harvest_agent::memory::{EditKey, MemoryScope, MemoryStore};
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let (sqlite, stores) = both(&db).await;
        let scope = MemoryScope::new("agent:assistant/mark");
        sqlite
            .apply(&scope, add_op("A"), &EditKey::new("k1"))
            .await
            .unwrap();
        stores.import(sqlite.memory_rows().unwrap()).await.unwrap();
        assert_eq!(stores.moved_digest().await.unwrap(), None);
        let (from, to) = (path_for(&db), dir.path().join("memory.aletheia"));
        let moved = || import_once(&stores, Some(&*sqlite), &from, &to);
        assert_eq!(moved().await.unwrap(), Moved::Baseline);
        assert_eq!(moved().await.unwrap(), Moved::Same);
    }

    /// Issue 130: a store that started with no memory rows names the rows
    /// that `memory.db` gains later.
    #[cfg(feature = "aletheia")]
    #[tokio::test]
    async fn memory_rows_after_a_start_with_none_are_named() {
        use autumn_harvest_agent::memory::{EditKey, MemoryScope, MemoryStore};
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let (sqlite, stores) = both(&db).await;
        let (from, to) = (path_for(&db), dir.path().join("memory.aletheia"));
        assert_eq!(
            import_once(&stores, None, &from, &to).await.unwrap(),
            Moved::Marked
        );
        // A memory.db with no memory row changes nothing.
        sqlite.mark_sent("brief:1").unwrap();
        let moved = || import_once(&stores, Some(&*sqlite), &from, &to);
        assert_eq!(moved().await.unwrap(), Moved::Same);
        sqlite
            .apply(
                &MemoryScope::new("agent:assistant/mark"),
                add_op("C"),
                &EditKey::new("k1"),
            )
            .await
            .unwrap();
        assert_eq!(moved().await.unwrap(), Moved::Changed);
    }

    /// Issue 130: a source that does not read stops no start. The check
    /// only warns.
    #[cfg(feature = "aletheia")]
    #[tokio::test]
    async fn a_source_that_does_not_read_stops_no_start() {
        use autumn_harvest_agent::memory::{EditKey, MemoryScope, MemoryStore};
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let (sqlite, stores) = both(&db).await;
        sqlite
            .apply(
                &MemoryScope::new("agent:assistant/mark"),
                add_op("A"),
                &EditKey::new("k1"),
            )
            .await
            .unwrap();
        let (from, to) = (path_for(&db), dir.path().join("memory.aletheia"));
        let moved = || import_once(&stores, Some(&*sqlite), &from, &to);
        assert_eq!(moved().await.unwrap(), Moved::Now);
        rusqlite::Connection::open(path_for(&db))
            .unwrap()
            .execute_batch("DROP TABLE episode_logs")
            .unwrap();
        assert_eq!(moved().await.unwrap(), Moved::Unchecked);
    }

    /// Issue 130: a store that moved before the check, with no source now,
    /// takes the empty baseline. A later memory.db with rows is named.
    #[cfg(feature = "aletheia")]
    #[tokio::test]
    async fn a_move_from_before_the_check_with_no_source_takes_the_empty_baseline() {
        use autumn_harvest_agent::memory::{EditKey, MemoryScope, MemoryStore};
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let (sqlite, stores) = both(&db).await;
        stores.mark_imported().await.unwrap();
        let (from, to) = (path_for(&db), dir.path().join("memory.aletheia"));
        assert_eq!(
            import_once(&stores, None, &from, &to).await.unwrap(),
            Moved::Baseline
        );
        assert_eq!(
            stores.moved_digest().await.unwrap().as_deref(),
            Some(littleguy_stores::EMPTY_MEMORY_DIGEST)
        );
        sqlite
            .apply(
                &MemoryScope::new("agent:assistant/mark"),
                add_op("C"),
                &EditKey::new("k1"),
            )
            .await
            .unwrap();
        assert_eq!(
            import_once(&stores, Some(&*sqlite), &from, &to)
                .await
                .unwrap(),
            Moved::Changed
        );
    }

    /// Issue 129: after the move, `recall` as of a time before it finds
    /// the facts of `memory.db`, and says that their time is a bound.
    #[cfg(feature = "aletheia")]
    #[tokio::test]
    async fn a_recall_as_of_a_time_before_the_move_finds_the_moved_facts() {
        use autumn_harvest_agent::memory::{EditKey, MemoryOp, MemoryStore};
        use serde_json::json;
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let scope = crate::recall::scope_of("mark");
        {
            let old = open(&db, None).unwrap();
            let tea = MemoryOp::Add {
                block: "memory".into(),
                text: "I prefer green tea".into(),
            };
            old.apply(&scope, tea, &EditKey::new("k1")).await.unwrap();
        }
        let stores = open_aletheia(&db, &MemoryConfig::default(), |_| None)
            .await
            .unwrap();
        let settings = littleguy_stores::aletheia::reembed::Settings::default();
        assert_eq!(stores.fill(&settings).await.unwrap(), 1);
        let ask = |input| {
            let stores = Arc::clone(&stores);
            async move {
                let recall =
                    crate::recall::parse(&input, &crate::recall::scope_of("mark")).unwrap();
                crate::recall::reply(&stores.recall(&recall).await.unwrap())
            }
        };
        let then = ask(json!({"query": "green tea", "kind": "facts", "as_of": "2026-01-01"})).await;
        assert_eq!(
            then["hits"][0]["text"],
            json!("I prefer green tea"),
            "{then}"
        );
        assert_eq!(then["hits"][0]["undated"], json!(true));
        let now = ask(json!({"query": "green tea", "kind": "facts"})).await;
        assert_eq!(now["hits"][0]["undated"], json!(true), "{now}");
        assert!(now["hits"][0]["at"].is_string());
    }

    #[cfg(feature = "aletheia")]
    #[tokio::test]
    async fn the_history_follows_the_config() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let stores = open_aletheia(&db, &MemoryConfig::default(), |_| None)
            .await
            .unwrap();
        assert!(
            stores.history_snapshots().await.unwrap().is_some(),
            "on by default since AletheiaDB 0.4"
        );
        drop(stores);
        let off = MemoryConfig {
            history: 0,
            ..MemoryConfig::default()
        };
        let stores = open_aletheia(&db, &off, |_| None).await.unwrap();
        assert_eq!(
            stores.history_snapshots().await.unwrap(),
            None,
            "zero turns it off"
        );
    }

    #[cfg(feature = "aletheia")]
    #[test]
    fn the_embedder_follows_the_config() {
        let local = embedder(&MemoryConfig::default(), |_| None).unwrap();
        assert_eq!(local.name(), littleguy_core::embed::HASHING_NAME);
        let config = MemoryConfig {
            embeddings: Some(littleguy_core::EmbeddingsConfig {
                url: "https://api.openai.com/v1".into(),
                model: "text-embedding-3-small".into(),
                dimensions: 1536,
                key_env: Some("OPENAI_API_KEY".into()),
            }),
            ..MemoryConfig::default()
        };
        let missing = embedder(&config, |_| None).unwrap_err().to_string();
        assert!(missing.contains("OPENAI_API_KEY"), "{missing}");
        let remote = embedder(&config, |_| Some("sk-test".into()));
        if cfg!(feature = "openai") {
            let remote = remote.unwrap();
            assert_eq!(remote.name(), "text-embedding-3-small");
            assert_eq!(remote.dimensions(), 1536);
        } else {
            assert!(remote.unwrap_err().to_string().contains("openai"));
        }
    }

    #[test]
    fn the_first_durable_open_moves_memory_db_into_the_tenant() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        open(&db, None).unwrap().mark_sent("brief:1").unwrap();
        let file = dir.path().join("mark.db");
        let keeper = tenant(&file);

        let stores = open(&db, Some(&file)).unwrap();
        assert!(stores.was_sent("brief:1").unwrap());
        assert!(!path_for(&db).exists());
        assert!(dir.path().join(IMPORTED_FILE).exists());

        // A later open finds no memory.db, and keeps the rows.
        drop(stores);
        assert!(open(&db, Some(&file)).unwrap().was_sent("brief:1").unwrap());

        // A crash after the copy leaves memory.db in place. The next open
        // completes the move.
        std::fs::copy(dir.path().join(IMPORTED_FILE), path_for(&db)).unwrap();
        assert!(open(&db, Some(&file)).unwrap().was_sent("brief:1").unwrap());
        assert!(!path_for(&db).exists());
        assert!(dir.path().join(format!("{IMPORTED_FILE}.2")).exists());

        // A memory.db that comes back stays unread beside a full tenant.
        open(&db, None).unwrap().mark_sent("brief:2").unwrap();
        let stores = open(&db, Some(&file)).unwrap();
        assert!(!stores.was_sent("brief:2").unwrap());
        assert!(path_for(&db).exists());
        drop(stores);

        // A memory.db that does not read stays, and the start goes on.
        std::fs::write(path_for(&db), "not a database file at all, just text").unwrap();
        assert!(open(&db, Some(&file)).unwrap().was_sent("brief:1").unwrap());
        assert!(path_for(&db).exists());
        drop(keeper);
    }

    #[cfg(feature = "aletheia")]
    #[test]
    fn the_move_status_reads_the_journal() {
        use littleguy_core::reembed::Phase;
        use littleguy_stores::aletheia::reembed::{self, Journal, Model};
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("memory.aletheia");
        assert!(move_status(&dir, false).unwrap().contains("never moved"));
        assert_eq!(move_status(&dir, true).unwrap(), "null");
        let mut journal = Journal {
            phase: Phase::Embedding,
            from: Model {
                name: String::from("hashing"),
                dimensions: 256,
            },
            to: Model {
                name: String::from("openai/text-embedding-3-small"),
                dimensions: 1536,
            },
            started_ms: 1,
            updated_ms: 2,
            total: 9,
            done: 3,
            waiting: None,
            backup: String::from("memory.aletheia.backup-256-1"),
            source: Vec::new(),
            rolled_back: false,
            error: Some(String::from("rate limited")),
        };
        let write = |journal: &Journal| {
            std::fs::write(
                reembed::journal_path(&dir),
                serde_json::to_vec(journal).unwrap(),
            )
            .unwrap();
        };
        write(&journal);
        let text = move_status(&dir, false).unwrap();
        assert!(
            text.contains(
                "hashing (256 dimensions) -> openai/text-embedding-3-small (1536 dimensions)"
            ),
            "{text}"
        );
        assert!(
            text.contains("taking the old vectors off 9 nodes"),
            "{text}"
        );
        assert!(text.contains("stopped: rate limited"), "{text}");
        assert!(
            move_status(&dir, true)
                .unwrap()
                .contains("\"phase\": \"embedding\"")
        );
        journal.phase = Phase::Done;
        journal.error = None;
        write(&journal);
        let text = move_status(&dir, false).unwrap();
        assert!(text.contains("memory.aletheia.backup-256-1"), "{text}");
        // A journal from before the count has no `waiting` key. It shows
        // the vectors that came off.
        let mut old = serde_json::to_value(&journal).unwrap();
        old.as_object_mut().unwrap().remove("waiting");
        std::fs::write(
            reembed::journal_path(&dir),
            serde_json::to_vec(&old).unwrap(),
        )
        .unwrap();
        let text = move_status(&dir, false).unwrap();
        assert!(text.contains("done: 3 nodes wait"), "{text}");
        // Issue #241: the count of the nodes that wait, with no vector too.
        journal.waiting = Some(7);
        write(&journal);
        let text = move_status(&dir, false).unwrap();
        assert!(text.contains("done: 7 nodes wait"), "{text}");
        journal.rolled_back = true;
        write(&journal);
        assert!(move_status(&dir, false).unwrap().contains("rolled back"));
    }

    /// The durable files of `mark` on `volume`, which ship to `replica`.
    #[cfg(all(feature = "aletheia", feature = "durability"))]
    async fn durable(volume: &Path, replica: &Path) -> crate::durability::Durability {
        let config = littleguy_core::DurabilityConfig {
            root: Some(volume.join("fleet")),
            restore_missing: true,
            rpo_secs: 2,
            replica: littleguy_core::Replica::Path(replica.to_path_buf()),
            prefix: String::from("littleguy"),
            ownership: None,
        };
        let owner = littleguy_core::OwnerName::new(String::from("mark")).unwrap();
        crate::durability::Durability::open(&config, &volume.join("lg.db"), &owner, None)
            .await
            .unwrap()
    }

    #[cfg(feature = "aletheia")]
    fn hashing(dimensions: u32) -> Arc<dyn littleguy_core::embed::Embedder> {
        Arc::new(littleguy_core::embed::HashingEmbedder::new(dimensions))
    }

    /// The entries of the `memory` block of `mark` in `stores`.
    #[cfg(feature = "aletheia")]
    async fn mark_entries(stores: &dyn autumn_harvest_agent::memory::MemoryStore) -> Vec<String> {
        let scope = autumn_harvest_agent::memory::MemoryScope::new("agent:assistant/mark");
        stores
            .load(&scope)
            .await
            .unwrap()
            .into_iter()
            .find(|block| block.label == "memory")
            .map(|block| block.entries)
            .unwrap_or_default()
    }

    #[cfg(feature = "aletheia")]
    async fn add_fact(stores: &dyn autumn_harvest_agent::memory::MemoryStore, fact: &str) {
        use autumn_harvest_agent::memory::{EditKey, MemoryOp, MemoryScope};
        let add = MemoryOp::Add {
            block: "memory".into(),
            text: fact.into(),
        };
        stores
            .apply(
                &MemoryScope::new("agent:assistant/mark"),
                add,
                &EditKey::new(fact),
            )
            .await
            .unwrap();
    }

    /// Regression: a move to new embeddings in `memory.aletheia` ran in a
    /// start that did not look there, so the start gave the memory up.
    #[cfg(all(feature = "aletheia", feature = "durability"))]
    #[test]
    fn a_start_looks_at_the_old_directory_until_the_durable_memory_has_it() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let old = littleguy_stores::aletheia::path_for(&db);
        let mut config = Config::for_owner(littleguy_core::OwnerName::new("mark").unwrap());
        assert_eq!(start_directories(&config, &db), std::slice::from_ref(&old));
        config.durability = Some(littleguy_core::DurabilityConfig {
            root: Some(dir.path().join("fleet")),
            restore_missing: true,
            rpo_secs: 2,
            replica: littleguy_core::Replica::Path(dir.path().join("replica")),
            prefix: String::from("littleguy"),
            ownership: None,
        });
        let data = directory(Some(&config), &db);
        assert_eq!(start_directories(&config, &db), [old, data.clone()]);
        std::fs::create_dir_all(&data).unwrap();
        assert_eq!(start_directories(&config, &db), [data]);
    }

    #[cfg(all(feature = "aletheia", feature = "durability"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_durable_start_moves_memory_aletheia_into_the_fleet() {
        let dir = tempfile::tempdir().unwrap();
        let (volume, replica) = (dir.path().join("volume"), dir.path().join("replica"));
        let db = volume.join("lg.db");
        {
            let old = open_aletheia(&db, &MemoryConfig::default(), |_| None)
                .await
                .unwrap();
            add_fact(&*old, "Mark drinks tea").await;
        }
        let old = littleguy_stores::aletheia::path_for(&db);
        assert!(old.is_dir());
        let durability = durable(&volume, &replica).await;
        let stores = open_aletheia_durable(&durability, &db, &MemoryConfig::default(), |_| None)
            .await
            .unwrap();
        assert_eq!(
            mark_entries(&*stores).await,
            vec![String::from("Mark drinks tea")]
        );
        assert!(!old.exists());
        let data = durability
            .memory_path()
            .unwrap()
            .join(crate::durability::DATA_DIR);
        assert!(data.is_dir());
        // The config names the same directory for the hooks and `lg embeddings`.
        let mut config = Config::for_owner(littleguy_core::OwnerName::new("mark").unwrap());
        config.durability = Some(littleguy_core::DurabilityConfig {
            root: Some(volume.join("fleet")),
            restore_missing: true,
            rpo_secs: 2,
            replica: littleguy_core::Replica::Path(replica.clone()),
            prefix: String::from("littleguy"),
            ownership: None,
        });
        assert_eq!(
            std::fs::canonicalize(directory(Some(&config), &db)).unwrap(),
            std::fs::canonicalize(&data).unwrap()
        );
        assert_eq!(directory(None, &db), old);
        drop(stores);
        durability.close().await;
        // A directory that comes back beside lg.db later stays there: the
        // fleet holds the memory.
        std::fs::create_dir_all(&old).unwrap();
        let durability = durable(&volume, &replica).await;
        let stores = open_aletheia_durable(&durability, &db, &MemoryConfig::default(), |_| None)
            .await
            .unwrap();
        assert_eq!(
            mark_entries(&*stores).await,
            vec![String::from("Mark drinks tea")]
        );
        assert!(old.is_dir());
        drop(stores);
        durability.close().await;
    }

    #[cfg(all(feature = "aletheia", feature = "durability"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn the_first_durable_start_imports_the_memory_of_the_tenant_once() {
        let dir = tempfile::tempdir().unwrap();
        let (volume, replica) = (dir.path().join("volume"), dir.path().join("replica"));
        let db = volume.join("lg.db");
        let durability = durable(&volume, &replica).await;
        let tenant = durability.tenant().unwrap().path().to_path_buf();
        // A durable owner kept its memory in the tenant database.
        let rows = open(&db, Some(&tenant)).unwrap();
        add_fact(&*rows, "Mark drinks tea").await;
        let stores = open_aletheia_durable(&durability, &db, &MemoryConfig::default(), |_| None)
            .await
            .unwrap();
        assert_eq!(
            mark_entries(&*stores).await,
            vec![String::from("Mark drinks tea")]
        );
        let moved = rows.memory_digest().unwrap();
        assert_eq!(stores.moved_digest().await.unwrap(), Some(moved.clone()));
        drop(stores);
        durability.close_memory().await;
        // A row that the tenant gains later does not move: the import ran
        // once. The rows stay in the tenant database.
        add_fact(&*rows, "stale").await;
        assert_ne!(rows.memory_digest().unwrap(), moved, "the start names it");
        let stores = open_aletheia_durable(&durability, &db, &MemoryConfig::default(), |_| None)
            .await
            .unwrap();
        assert_eq!(
            mark_entries(&*stores).await,
            vec![String::from("Mark drinks tea")]
        );
        assert_eq!(
            mark_entries(&*rows).await,
            vec![String::from("Mark drinks tea"), String::from("stale")]
        );
        drop((stores, rows));
        durability.close().await;
    }

    /// Issue 130: the first durable start moves memory.aletheia into the
    /// fleet and memory.db into the tenant. The digest of the tenant rows
    /// is the digest of the move, so the start names no change.
    #[cfg(all(feature = "aletheia", feature = "durability"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_move_into_durability_keeps_the_digest_of_the_rows() {
        let dir = tempfile::tempdir().unwrap();
        let (volume, replica) = (dir.path().join("volume"), dir.path().join("replica"));
        let db = volume.join("lg.db");
        std::fs::create_dir_all(&volume).unwrap();
        add_fact(&*open(&db, None).unwrap(), "Mark drinks tea").await;
        let config = MemoryConfig::default();
        let digest = open(&db, None).unwrap().memory_digest().unwrap();
        let stores = open_aletheia(&db, &config, |_| None).await.unwrap();
        assert_eq!(stores.moved_digest().await.unwrap(), Some(digest.clone()));
        drop(stores);
        let durability = durable(&volume, &replica).await;
        let stores = open_aletheia_durable(&durability, &db, &config, |_| None)
            .await
            .unwrap();
        let tenant = durability.tenant().unwrap().path().to_path_buf();
        let rows = open(&db, Some(&tenant)).unwrap();
        assert_eq!(rows.memory_digest().unwrap(), digest);
        assert_eq!(stores.moved_digest().await.unwrap(), Some(digest));
        assert_eq!(
            mark_entries(&*stores).await,
            vec![String::from("Mark drinks tea")]
        );
        drop((stores, rows));
        durability.close().await;
    }

    /// Appends the episode `id` of one chat of Mark.
    #[cfg(all(feature = "aletheia", feature = "durability"))]
    async fn chat(stores: &littleguy_stores::aletheia::AletheiaStores, id: &str) {
        use autumn_harvest_agent::episode::{Episode, EpisodeStore};
        use autumn_harvest_agent::memory::{EditKey, MemoryScope};
        let episode = Episode {
            id: id.into(),
            text: "a chat".into(),
            stop: autumn_harvest_agent::AgentStop::Completed,
            at_ms: 1_700_000_000_000,
            labels: std::collections::BTreeSet::new(),
        };
        stores
            .append(
                &MemoryScope::new("agent:assistant/mark:episodes"),
                &EditKey::new(format!("episode:{id}")),
                episode,
                100,
            )
            .await
            .unwrap();
    }

    /// The start of a fleet agent hung on a version that named itself (ADR
    /// `a-looped-history-mends-at-open`).
    #[cfg(all(feature = "aletheia", feature = "durability"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_looped_durable_memory_opens() {
        use autumn_plugin_aletheiadb::aletheiadb::storage::index_persistence::temporal::{
            load_temporal_index, save_temporal_index,
        };
        let dir = tempfile::tempdir().unwrap();
        let (volume, replica) = (dir.path().join("volume"), dir.path().join("replica"));
        let db = volume.join("lg.db");
        let durability = durable(&volume, &replica).await;
        let stores = open_durable_with(&durability, &db, 0, hashing(16))
            .await
            .unwrap();
        add_fact(&*stores, "Mark drinks tea").await;
        let data = durability
            .memory_path()
            .unwrap()
            .join(crate::durability::DATA_DIR);
        drop(stores);
        durability.close_memory().await;
        // The close saves the indexes.
        let file = data.join("indexes/indexes/temporal/versions.idx");
        let mut history = load_temporal_index(&file).unwrap();
        let mut looped = 0;
        for version in &mut history.node_versions {
            if version.prev_version.is_some() {
                version.prev_version = Some(version.version_id);
                looped += 1;
            }
        }
        assert!(looped > 0);
        save_temporal_index(&history, &file).unwrap();
        let stores = tokio::time::timeout(
            std::time::Duration::from_mins(1),
            open_durable_with(&durability, &db, 0, hashing(16)),
        )
        .await
        .expect("the open ends")
        .unwrap();
        assert_eq!(
            mark_entries(&*stores).await,
            vec![String::from("Mark drinks tea")]
        );
        drop(stores);
        durability.close().await;
    }

    /// Copies the vector index files of a save with one fact beside a memory
    /// that saved more facts, as a daemon that dies between the vectors and
    /// their ids leaves them. With `ordered`, the times of the files show no
    /// broken save.
    #[cfg(all(feature = "aletheia", feature = "durability"))]
    async fn a_torn_vector_index_opens(ordered: bool, history: usize) {
        const IDS: [&str; 2] = ["current.usearch.mappings", "mappings.idx"];
        let dir = tempfile::tempdir().unwrap();
        let (volume, replica) = (dir.path().join("volume"), dir.path().join("replica"));
        let db = volume.join("lg.db");
        let durability = durable(&volume, &replica).await;
        let data = durability
            .memory_path()
            .unwrap()
            .join(crate::durability::DATA_DIR);
        let vectors = data.join("indexes/indexes/vector/embedding");
        let mut old = Vec::new();
        let mut indexed = 0;
        for facts in [
            vec!["Mark drinks tea"],
            vec!["Mark has a bike", "Ben plays piano"],
        ] {
            let stores = open_durable_with(&durability, &db, history, hashing(16))
                .await
                .unwrap();
            for fact in facts {
                add_fact(&*stores, fact).await;
            }
            indexed = stores.health().await.unwrap().vectors;
            drop(stores);
            durability.close_memory().await;
            old.push(IDS.map(|name| std::fs::read(vectors.join(name)).unwrap()));
            // A save this small can write its nodes and its vectors in one
            // tick of the clock. The next open then sets the index aside,
            // and keeps one more copy. Older nodes show a save that ended.
            std::fs::File::options()
                .write(true)
                .open(data.join("indexes/indexes/graph/adjacency.idx"))
                .unwrap()
                .set_modified(std::time::UNIX_EPOCH)
                .unwrap();
        }
        assert_ne!(old[0], old[1], "the second save has more ids");
        let copies = || -> Vec<_> {
            std::fs::read_dir(data.parent().unwrap())
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .filter(|path| path.to_string_lossy().contains(".old-index-"))
                .collect()
        };
        // The clock of the files is coarse on Windows. The nodes and the
        // vectors of a small save can get one time there, and the second
        // open above then kept a copy of its own.
        let earlier = copies();
        for (name, bytes) in IDS.iter().zip(&old[0]) {
            let file = vectors.join(name);
            let at = std::fs::metadata(&file).unwrap().modified().unwrap();
            std::fs::write(&file, bytes).unwrap();
            let at = if ordered { at } else { std::time::UNIX_EPOCH };
            std::fs::File::options()
                .write(true)
                .open(&file)
                .unwrap()
                .set_modified(at)
                .unwrap();
        }
        let stores = open_durable_with(&durability, &db, history, hashing(16))
            .await
            .unwrap();
        assert_eq!(
            mark_entries(&*stores).await,
            ["Mark drinks tea", "Mark has a bike", "Ben plays piano"]
        );
        let health = stores.health().await.unwrap();
        assert!(indexed >= 3, "each fact has a vector");
        assert_eq!(health.vectors, indexed, "the index has each vector again");
        // The files that did not agree stay beside the memory.
        let kept: Vec<_> = copies()
            .into_iter()
            .filter(|path| !earlier.contains(path))
            .collect();
        if ordered {
            // Since AletheiaDB 0.7 the engine finds the damage itself. It
            // loads no index, and the open fills a new one in its place.
            assert!(kept.is_empty(), "{kept:?}");
            drop(stores);
            durability.close().await;
            return;
        }
        let [copy] = kept.as_slice() else {
            panic!("the open keeps one copy, not {kept:?}");
        };
        for (name, bytes) in IDS.iter().zip(&old[0]) {
            let file = copy.join("vector/embedding").join(name);
            assert_eq!(&std::fs::read(file).unwrap(), bytes);
        }
        drop(stores);
        durability.close().await;
    }

    /// Two agents served with no memory after an upgrade cut their last save
    /// short: "the vector operation is not valid" at each open.
    #[cfg(all(feature = "aletheia", feature = "durability"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_durable_memory_opens_after_a_save_that_did_not_end() {
        for history in [0, 100] {
            a_torn_vector_index_opens(false, history).await;
        }
    }

    /// The times of the files can agree on a volume that came back from a
    /// copy. The engine then finds the damage by the count of the ids.
    #[cfg(all(feature = "aletheia", feature = "durability"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_durable_memory_opens_when_the_engine_skips_its_vector_index() {
        for history in [0, 100] {
            a_torn_vector_index_opens(true, history).await;
        }
    }

    /// Issue #228: a crash leaves a durable memory with its WAL alone. The
    /// open replays it in full and counts each version one time.
    #[cfg(all(feature = "aletheia", feature = "durability"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_durable_memory_counts_each_version_once_after_a_full_replay() {
        use autumn_harvest_agent::memory::{EditKey, MemoryOp, MemoryScope, MemoryStore};
        let dir = tempfile::tempdir().unwrap();
        let (volume, replica) = (dir.path().join("volume"), dir.path().join("replica"));
        let db = volume.join("lg.db");
        let durability = durable(&volume, &replica).await;
        let stores = open_durable_with(&durability, &db, 0, hashing(16))
            .await
            .unwrap();
        // Each chat writes its fact, then its episode, as the daemon does.
        add_fact(&*stores, "Mark drinks tea").await;
        chat(&stores, "e1").await;
        let replace = MemoryOp::Replace {
            block: "memory".into(),
            old: "tea".into(),
            text: "Mark drinks coffee".into(),
        };
        stores
            .apply(
                &MemoryScope::new("agent:assistant/mark"),
                replace,
                &EditKey::new("replace"),
            )
            .await
            .unwrap();
        chat(&stores, "e2").await;
        let data = durability
            .memory_path()
            .unwrap()
            .join(crate::durability::DATA_DIR);
        // The WAL alone, as a crash before a persist leaves it.
        let wal = dir.path().join("wal");
        std::fs::create_dir_all(&wal).unwrap();
        for file in std::fs::read_dir(data.join("wal")).unwrap() {
            let file = file.unwrap();
            std::fs::copy(file.path(), wal.join(file.file_name())).unwrap();
        }
        drop(stores);
        durability.close_memory().await;
        std::fs::remove_dir_all(&data).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        std::fs::rename(&wal, data.join("wal")).unwrap();
        let stores = open_durable_with(&durability, &db, 0, hashing(16))
            .await
            .unwrap();
        let versions = stores.health().await.unwrap().versions;
        assert_eq!(
            versions.anchors + versions.deltas,
            versions.node_versions + versions.edge_versions,
            "{versions:?}"
        );
        assert_eq!(
            mark_entries(&*stores).await,
            vec![String::from("Mark drinks coffee")]
        );
        drop(stores);
        durability.close().await;
    }

    #[cfg(all(feature = "aletheia", feature = "durability"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_durable_memory_moves_to_new_dimensions_and_ships_them() {
        let dir = tempfile::tempdir().unwrap();
        let (volume, replica) = (dir.path().join("volume"), dir.path().join("replica"));
        let db = volume.join("lg.db");
        let durability = durable(&volume, &replica).await;
        let stores = open_durable_with(&durability, &db, 0, hashing(16))
            .await
            .unwrap();
        add_fact(&*stores, "Mark drinks tea").await;
        drop(stores);
        durability.close_memory().await;
        let stores = open_durable_with(&durability, &db, 0, hashing(32))
            .await
            .unwrap();
        assert_eq!(
            mark_entries(&*stores).await,
            vec![String::from("Mark drinks tea")]
        );
        let data = durability
            .memory_path()
            .unwrap()
            .join(crate::durability::DATA_DIR);
        let journal = littleguy_stores::aletheia::reembed::status(&data)
            .unwrap()
            .expect("the move keeps its journal");
        assert_eq!(journal.to.dimensions, 32);
        drop(stores);
        durability.close().await;
        // A new volume restores the moved memory, at the new length.
        let fresh = dir.path().join("fresh");
        let durability = durable(&fresh, &replica).await;
        let stores = open_durable_with(&durability, &fresh.join("lg.db"), 0, hashing(32))
            .await
            .unwrap();
        assert_eq!(
            mark_entries(&*stores).await,
            vec![String::from("Mark drinks tea")]
        );
        drop(stores);
        durability.close().await;
    }

    /// A daemon that died before its first save leaves no index files. A
    /// new embedder at the next start still moves the memory.
    #[cfg(all(feature = "aletheia", feature = "durability"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_durable_memory_with_no_index_files_moves_to_new_dimensions() {
        let dir = tempfile::tempdir().unwrap();
        let (volume, replica) = (dir.path().join("volume"), dir.path().join("replica"));
        let db = volume.join("lg.db");
        let durability = durable(&volume, &replica).await;
        let stores = open_durable_with(&durability, &db, 0, hashing(16))
            .await
            .unwrap();
        add_fact(&*stores, "Mark drinks tea").await;
        drop(stores);
        let data = durability
            .memory_path()
            .unwrap()
            .join(crate::durability::DATA_DIR);
        durability.close().await;
        let vectors = ["indexes", "indexes", "vector"];
        std::fs::remove_dir_all(vectors.iter().fold(data, |at, part| at.join(part))).unwrap();
        let durability = durable(&volume, &replica).await;
        let stores = open_durable_with(&durability, &db, 0, hashing(32))
            .await
            .unwrap();
        assert_eq!(
            mark_entries(&*stores).await,
            vec![String::from("Mark drinks tea")]
        );
        drop(stores);
        durability.close().await;
    }

    #[cfg(all(feature = "aletheia", feature = "durability"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn the_first_durable_start_moves_memory_db_before_the_import() {
        let dir = tempfile::tempdir().unwrap();
        let (volume, replica) = (dir.path().join("volume"), dir.path().join("replica"));
        let db = volume.join("lg.db");
        std::fs::create_dir_all(&volume).unwrap();
        // A home on the SQLite memory, before any durability.
        {
            let old = open(&db, None).unwrap();
            add_fact(&*old, "Mark drinks tea").await;
        }
        let durability = durable(&volume, &replica).await;
        let stores = open_aletheia_durable(&durability, &db, &MemoryConfig::default(), |_| None)
            .await
            .unwrap();
        assert_eq!(
            mark_entries(&*stores).await,
            vec![String::from("Mark drinks tea")]
        );
        assert!(!path_for(&db).exists());
        assert!(volume.join(IMPORTED_FILE).exists());
        drop(stores);
        durability.close().await;
    }

    #[cfg(all(feature = "aletheia", feature = "durability"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_durable_start_finishes_a_move_that_stopped_before_its_promote() {
        use littleguy_stores::aletheia::reembed;
        let dir = tempfile::tempdir().unwrap();
        let (volume, replica) = (dir.path().join("volume"), dir.path().join("replica"));
        let db = volume.join("lg.db");
        let durability = durable(&volume, &replica).await;
        let stores = open_durable_with(&durability, &db, 0, hashing(16))
            .await
            .unwrap();
        add_fact(&*stores, "Mark drinks tea").await;
        drop(stores);
        durability.close_memory().await;
        let stores = open_durable_with(&durability, &db, 0, hashing(32))
            .await
            .unwrap();
        drop(stores);
        durability.close_memory().await;
        // A crash after the retire of the old directory and before the
        // promote of the checked copy: no `data/`, only the copy beside it.
        let data = durability
            .memory_path()
            .unwrap()
            .join(crate::durability::DATA_DIR);
        let mut journal = reembed::status(&data).unwrap().unwrap();
        journal.phase = littleguy_core::reembed::Phase::Ready;
        std::fs::write(
            reembed::journal_path(&data),
            serde_json::to_vec(&journal).unwrap(),
        )
        .unwrap();
        std::fs::rename(&data, reembed::next_path(&data)).unwrap();
        let stores = open_durable_with(&durability, &db, 0, hashing(32))
            .await
            .unwrap();
        assert_eq!(
            mark_entries(&*stores).await,
            vec![String::from("Mark drinks tea")]
        );
        assert!(data.is_dir());
        assert!(!reembed::next_path(&data).exists());
        assert_eq!(
            reembed::status(&data).unwrap().unwrap().phase,
            littleguy_core::reembed::Phase::Done
        );
        drop(stores);
        durability.close().await;
    }

    #[cfg(all(feature = "aletheia", feature = "durability"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_durable_start_finishes_a_legacy_move_before_it_moves_the_memory() {
        use littleguy_stores::aletheia::{AletheiaStores, reembed};
        let dir = tempfile::tempdir().unwrap();
        let (volume, replica) = (dir.path().join("volume"), dir.path().join("replica"));
        let db = volume.join("lg.db");
        let old = littleguy_stores::aletheia::path_for(&db);
        {
            let stores = AletheiaStores::open(&old, hashing(16), 0).await.unwrap();
            stores.mark_imported().await.unwrap();
            add_fact(&stores, "Mark drinks tea").await;
        }
        // A move to new embeddings beside lg.db, before durability.
        drop(AletheiaStores::open(&old, hashing(32), 0).await.unwrap());
        // A crash after the retire and before the promote: no
        // memory.aletheia, only its checked copy beside it.
        let mut journal = reembed::status(&old).unwrap().unwrap();
        journal.phase = littleguy_core::reembed::Phase::Ready;
        std::fs::write(
            reembed::journal_path(&old),
            serde_json::to_vec(&journal).unwrap(),
        )
        .unwrap();
        std::fs::rename(&old, reembed::next_path(&old)).unwrap();
        let durability = durable(&volume, &replica).await;
        let stores = open_durable_with(&durability, &db, 0, hashing(32))
            .await
            .unwrap();
        assert_eq!(
            mark_entries(&*stores).await,
            vec![String::from("Mark drinks tea")]
        );
        assert!(!old.exists());
        assert!(!reembed::next_path(&old).exists());
        drop(stores);
        durability.close().await;
    }

    /// A move to new embeddings that stopped after the retire and before
    /// the promote finishes at the next start. The private mode of the
    /// memory folder must not make the folder before the move settles.
    #[cfg(unix)]
    #[cfg(feature = "aletheia")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_start_finishes_a_move_that_stopped_before_its_promote() {
        use std::os::unix::fs::PermissionsExt as _;

        use littleguy_stores::aletheia::{AletheiaStores, reembed};
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let old = littleguy_stores::aletheia::path_for(&db);
        {
            let stores = AletheiaStores::open(&old, hashing(16), 0).await.unwrap();
            stores.mark_imported().await.unwrap();
            add_fact(&stores, "Mark drinks tea").await;
        }
        // A move to the embedder of the default config.
        drop(
            open_aletheia(&db, &MemoryConfig::default(), |_| None)
                .await
                .unwrap(),
        );
        // A crash after the retire and before the promote.
        let mut journal = reembed::status(&old).unwrap().unwrap();
        journal.phase = littleguy_core::reembed::Phase::Ready;
        std::fs::write(
            reembed::journal_path(&old),
            serde_json::to_vec(&journal).unwrap(),
        )
        .unwrap();
        std::fs::rename(&old, reembed::next_path(&old)).unwrap();
        let stores = open_aletheia(&db, &MemoryConfig::default(), |_| None)
            .await
            .unwrap();
        assert_eq!(
            mark_entries(&*stores).await,
            vec![String::from("Mark drinks tea")]
        );
        assert!(!reembed::next_path(&old).exists());
        let mode = std::fs::metadata(&old).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "the promoted folder is private");
    }
}
