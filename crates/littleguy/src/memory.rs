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
//! it. `[memory] backend = "sqlite"` keeps them in `memory.db`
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
use littleguy_core::{Config, MemoryBackend, MemoryConfig};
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

/// The store that `config` asks for. With no `backend`, a build with the
/// `aletheia` feature takes AletheiaDB, unless `[durability]` keeps the memory
/// in its tenant database (ADR 0017). A build without it takes SQLite.
#[must_use]
pub fn backend(config: &Config) -> MemoryBackend {
    config.memory.backend.unwrap_or_else(|| {
        if cfg!(feature = "aletheia") && config.durability.is_none() {
            MemoryBackend::Aletheia
        } else {
            MemoryBackend::Sqlite
        }
    })
}

/// Gives the harness the stores, and the agents of `db` a directory, so the
/// consolidation dispatcher finds the assistant.
#[must_use]
pub fn harness(harness: AgentHarness, stores: Stores, db: &Path) -> AgentHarness {
    let harness = match stores {
        Stores::Sqlite(stores) => harness
            .memory(recorded(stores.clone(), &stores))
            .episodes(stores),
        #[cfg(feature = "aletheia")]
        Stores::Aletheia(stores, log) => harness
            .memory(recorded(stores.clone(), &log))
            .episodes(stores),
    };
    harness.directory(Arc::new(autumn_harvest_agent::sqlite::Directory::open(db)))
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
    let stores = AletheiaStores::open(&dir, embedder(config, key)?, config.history)
        .await
        .with_context(|| format!("opening {}", dir.display()))?;
    if !stores.imported().await? {
        let old = path_for(db);
        if old.exists() {
            let rows = SqliteStores::open(&old)
                .with_context(|| format!("opening {}", old.display()))?
                .memory_rows()?;
            if stores.import(rows).await? {
                tracing::info!(from = %old.display(), to = %dir.display(), "the memory moved into AletheiaDB");
            }
        } else {
            stores.mark_imported().await?;
        }
    }
    Ok(Arc::new(stores))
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
    let settings = littleguy_stores::aletheia::reembed::Settings::default();
    let mut ticker = tokio::time::interval(FILL_EVERY);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        ticker.tick().await;
        if let Err(error) = stores.fill(&settings).await {
            tracing::warn!(%error, "the vectors that wait fill at the next tick");
        }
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
            journal.done,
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
        journal.rolled_back = true;
        write(&journal);
        assert!(move_status(&dir, false).unwrap().contains("rolled back"));
    }
}
