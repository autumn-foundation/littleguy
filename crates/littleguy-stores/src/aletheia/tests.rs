use std::collections::BTreeSet;
use std::sync::Arc;

use autumn_harvest_agent::AgentStop;
use autumn_harvest_agent::episode::{Episode, EpisodeStore, InMemoryEpisodeStore, PassMark};
use autumn_harvest_agent::memory::{
    EditKey, InMemoryMemoryStore, MemoryChange, MemoryOp, MemoryScope, MemoryStore, MemoryUndo,
    MemoryUndone,
};
use littleguy_core::embed::{Embedder, HashingEmbedder};
use proptest::prelude::*;

use super::*;

pub(super) fn embedder() -> Arc<dyn Embedder> {
    Arc::new(HashingEmbedder::new(64))
}

pub(super) async fn store() -> AletheiaStores {
    AletheiaStores::open_in_memory(embedder(), TEST_HISTORY)
        .await
        .unwrap()
}

pub(super) fn scope() -> MemoryScope {
    MemoryScope::new("agent:assistant/mark")
}

/// The scope of the episode log, as the engine names it.
pub(super) fn log_scope() -> MemoryScope {
    MemoryScope::new("agent:assistant/mark:episodes")
}

pub(super) fn add(text: &str) -> MemoryOp {
    MemoryOp::Add {
        block: String::from("memory"),
        text: String::from(text),
    }
}

pub(super) fn replace(old: &str, text: &str) -> MemoryOp {
    MemoryOp::Replace {
        block: String::from("memory"),
        old: String::from(old),
        text: String::from(text),
    }
}

pub(super) fn remove(old: &str) -> MemoryOp {
    MemoryOp::Remove {
        block: String::from("memory"),
        old: String::from(old),
    }
}

async fn entries(store: &AletheiaStores) -> Vec<String> {
    let blocks = MemoryStore::load(store, &scope()).await.unwrap();
    blocks
        .into_iter()
        .find(|block| block.label == "memory")
        .unwrap()
        .entries
}

pub(super) fn episode(id: &str, text: &str) -> Episode {
    Episode {
        id: String::from(id),
        text: String::from(text),
        stop: AgentStop::Completed,
        at_ms: 1_700_000_000_000,
        labels: BTreeSet::new(),
    }
}

pub(super) fn recall(query: &str, kinds: Vec<RecallKind>) -> Recall {
    Recall {
        facts: scope(),
        episodes: log_scope(),
        notes: MemoryScope::new(format!("{}:notes", scope().as_str())),
        plans: MemoryScope::new("agent:assistant/mark:plans"),
        skills: MemoryScope::new("agent:assistant/mark:skills"),
        research: MemoryScope::new("agent:assistant/mark:research"),
        query: query.to_owned(),
        limit: 5,
        kinds,
        window: Window::Ever,
        expand: true,
    }
}

#[tokio::test]
async fn a_memory_edit_survives_a_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DIRECTORY);
    {
        let store = AletheiaStores::open(&path, embedder(), TEST_HISTORY)
            .await
            .unwrap();
        store
            .apply(&scope(), add("Mark likes tea"), &EditKey::new("k1"))
            .await
            .unwrap();
    }
    let store = AletheiaStores::open(&path, embedder(), TEST_HISTORY)
        .await
        .unwrap();
    assert_eq!(entries(&store).await, vec![String::from("Mark likes tea")]);
    // The key survives too.
    store
        .apply(&scope(), remove("tea"), &EditKey::new("k2"))
        .await
        .unwrap();
    let retry = store
        .apply(&scope(), add("Mark likes tea"), &EditKey::new("k1"))
        .await
        .unwrap();
    assert_eq!(retry.entries, Vec::<String>::new());
}

#[tokio::test]
async fn a_second_process_cannot_open_the_directory() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DIRECTORY);
    let first = AletheiaStores::open(&path, embedder(), TEST_HISTORY)
        .await
        .unwrap();
    let second = AletheiaStores::open(&path, embedder(), TEST_HISTORY)
        .await
        .unwrap_err();
    assert!(matches!(second, OpenError::Locked(_)), "{second}");
    assert!(
        second.to_string().contains("memory.aletheia.lock"),
        "{second}"
    );
    drop(first);
    AletheiaStores::open(&path, embedder(), TEST_HISTORY)
        .await
        .unwrap();
}

/// The `aletheia` command does not take the lock file of littleguy, but the
/// engine locks the directory itself. The open must not take that lock for
/// a change of settings, and remove the record of the temporal index.
#[tokio::test]
async fn a_directory_that_another_tool_holds_does_not_open_and_does_not_change() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DIRECTORY);
    let mut config = fleet_template(embedder().dimensions(), TEST_HISTORY);
    config.path = path.to_string_lossy().into_owned();
    let tool = AletheiaDb::open(config).await.unwrap();
    let record = path.join(HISTORY_FILE);
    std::fs::create_dir_all(record.parent().unwrap()).unwrap();
    std::fs::write(&record, b"kept").unwrap();
    let error = AletheiaStores::open(&path, embedder(), TEST_HISTORY)
        .await
        .unwrap_err();
    assert!(matches!(error, OpenError::Locked(_)), "{error}");
    assert_eq!(std::fs::read(&record).unwrap(), b"kept");
    drop(tool);
}

#[tokio::test]
async fn other_dimensions_move_the_memory() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DIRECTORY);
    drop(
        AletheiaStores::open(&path, embedder(), TEST_HISTORY)
            .await
            .unwrap(),
    );
    AletheiaStores::open(&path, Arc::new(HashingEmbedder::new(32)), TEST_HISTORY)
        .await
        .unwrap();
    let journal = reembed::status(&path).unwrap().unwrap();
    assert_eq!(
        (
            journal.from.dimensions,
            journal.to.dimensions,
            journal.phase
        ),
        (64, 32, littleguy_core::reembed::Phase::Done)
    );
}

#[tokio::test]
async fn an_edit_key_applies_once() {
    let store = store().await;
    store
        .apply(&scope(), add("a"), &EditKey::new("k1"))
        .await
        .unwrap();
    store
        .apply(&scope(), remove("a"), &EditKey::new("k2"))
        .await
        .unwrap();
    let retry = store
        .apply(&scope(), add("a"), &EditKey::new("k1"))
        .await
        .unwrap();
    assert_eq!(retry.entries, Vec::<String>::new());
    assert_eq!(entries(&store).await, Vec::<String>::new());
}

#[tokio::test]
async fn a_failed_edit_keeps_its_failure() {
    let store = store().await;
    let first = store
        .apply(&scope(), remove("tea"), &EditKey::new("k1"))
        .await
        .unwrap_err();
    store
        .apply(&scope(), add("tea"), &EditKey::new("k2"))
        .await
        .unwrap();
    let retry = store
        .apply(&scope(), remove("tea"), &EditKey::new("k1"))
        .await
        .unwrap_err();
    assert_eq!(retry, first);
    assert_eq!(entries(&store).await, vec![String::from("tea")]);
}

#[tokio::test]
async fn an_entry_keeps_its_flow_labels() {
    let store = store().await;
    let labels = BTreeSet::from([String::from("untrusted")]);
    store
        .apply_labelled(&scope(), add("from the web"), &EditKey::new("k1"), &labels)
        .await
        .unwrap();
    let blocks = MemoryStore::load(&store, &scope()).await.unwrap();
    assert_eq!(
        autumn_harvest_agent::memory::snapshot_labels(&blocks),
        labels
    );
}

#[tokio::test]
async fn a_memory_clear_removes_the_entries_and_the_keys() {
    let store = store().await;
    store
        .apply(&scope(), add("a"), &EditKey::new("k1"))
        .await
        .unwrap();
    MemoryStore::clear(&store, &scope()).await.unwrap();
    assert_eq!(entries(&store).await, Vec::<String>::new());
    store
        .apply(&scope(), add("a"), &EditKey::new("k1"))
        .await
        .unwrap();
    assert_eq!(entries(&store).await, vec![String::from("a")]);
}

#[tokio::test]
async fn set_limits_sizes_new_and_stored_blocks_and_never_drops_an_entry() {
    let store = store().await;
    store
        .set_limits(&[("memory", 16_000), ("user", 4_000)])
        .await
        .unwrap();
    let limit = |blocks: &[MemoryBlock], label: &str| {
        blocks
            .iter()
            .find(|block| block.label == label)
            .unwrap()
            .limit_chars
    };
    let fresh = MemoryStore::load(&store, &scope()).await.unwrap();
    assert_eq!(limit(&fresh, "memory"), 16_000);
    assert_eq!(limit(&fresh, "user"), 4_000);
    store
        .apply(&scope(), add(&"x".repeat(300)), &EditKey::new("k1"))
        .await
        .unwrap();
    store.set_limits(&[("memory", 100)]).await.unwrap();
    let stored = MemoryStore::load(&store, &scope()).await.unwrap();
    assert_eq!(limit(&stored, "memory"), 300, "a block keeps what it uses");
    let other = MemoryStore::load(&store, &MemoryScope::new("other"))
        .await
        .unwrap();
    assert_eq!(limit(&other, "memory"), 100);
}

#[tokio::test]
async fn the_oldest_edit_keys_are_forgotten() {
    let store = store().await;
    let total = MAX_EDIT_KEYS + 2;
    for n in 0..total {
        store
            .apply(&scope(), add("same"), &EditKey::new(format!("k{n}")))
            .await
            .unwrap();
    }
    let kept = store
        .db
        .read(|tx| tx.find_nodes(EDIT_KEY, "kind", &Value::from(EDIT_KEY)))
        .await
        .unwrap();
    assert_eq!(kept.len() as u64, MAX_EDIT_KEYS);
    // The oldest key applies again: it is forgotten.
    let again = store
        .apply(&scope(), add("again"), &EditKey::new("k0"))
        .await
        .unwrap();
    assert!(again.entries.contains(&String::from("again")));
}

#[tokio::test]
async fn a_replaced_entry_stays_as_a_fact_that_recall_finds() {
    let store = store().await;
    store
        .apply(
            &scope(),
            add("Mark drinks green tea every morning"),
            &EditKey::new("k1"),
        )
        .await
        .unwrap();
    store
        .apply(
            &scope(),
            replace("green tea", "Mark drinks black coffee every morning"),
            &EditKey::new("k2"),
        )
        .await
        .unwrap();
    let hits = store
        .recall(&recall("green tea morning", vec![RecallKind::Fact]))
        .await
        .unwrap();
    // A search with no time finds both facts. Each hit says if it is
    // current (issue 128).
    let tea = hits
        .iter()
        .find(|hit| hit.text.contains("green tea"))
        .expect("the replaced fact");
    assert!(!tea.current, "the replace ended it");
    let coffee = hits
        .iter()
        .find(|hit| hit.text.contains("coffee"))
        .expect("the new fact");
    assert!(coffee.current);
    assert_eq!(coffee.block.as_deref(), Some("memory"));

    // The old fact keeps its versions, linked from the new one.
    let (old, new) = store
        .db
        .read(|tx| {
            let mut all = Vec::new();
            for id in tx.find_nodes(FACT, "kind", &Value::from(FACT))? {
                all.push(tx.get_node(id)?);
            }
            Ok(all)
        })
        .await
        .map(|nodes| {
            let new = nodes
                .into_iter()
                .find(|n| text(n, "text").is_some_and(|t| t.contains("coffee")))
                .unwrap();
            (uint(&new, "replaces"), new)
        })
        .unwrap();
    assert!(old > 0);
    assert!(new.properties.contains_key(EMBEDDING));
    let ended = store.db.get_node(old).await.unwrap();
    assert!(int(&ended, "ended_ms") > 0, "the old fact ended");
    assert_eq!(ended.properties["live"], Value::Null);
    let history = store.db.node_history(old).await.unwrap();
    assert!(history.len() >= 2, "the old fact keeps its versions");
}

/// Issue 128: a search with no time finds a removed fact. The hit says
/// that the fact is not current.
#[tokio::test]
async fn a_recall_with_no_time_finds_a_removed_fact() {
    let store = store().await;
    store
        .apply(
            &scope(),
            add("my allergy is penicillin"),
            &EditKey::new("k1"),
        )
        .await
        .unwrap();
    store
        .apply(&scope(), remove("penicillin"), &EditKey::new("k2"))
        .await
        .unwrap();
    let hits = store
        .recall(&recall("allergy penicillin", vec![RecallKind::Fact]))
        .await
        .unwrap();
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].text, "my allergy is penicillin");
    assert_eq!(hits[0].block.as_deref(), Some("memory"));
    assert!(!hits[0].current, "the remove ended it");
}

/// Issue 130: a recall does not fill its limit with hits that share no
/// meaning with the query.
#[tokio::test]
async fn a_recall_keeps_out_a_hit_with_no_likeness() {
    let unlike = "the car is blue";
    let hashing = HashingEmbedder::new(64);
    let likeness = littleguy_core::embed::cosine(&hashing.vector("tea"), &hashing.vector(unlike));
    assert!(
        likeness.abs() < f32::EPSILON,
        "the setup needs no shared slot"
    );
    let store = store().await;
    for (n, text) in ["Mark drinks green tea", unlike].into_iter().enumerate() {
        store
            .apply(&scope(), add(text), &EditKey::new(format!("k{n}")))
            .await
            .unwrap();
    }
    let hits = store
        .recall(&recall("tea", vec![RecallKind::Fact]))
        .await
        .unwrap();
    let texts: Vec<&str> = hits.iter().map(|hit| hit.text.as_str()).collect();
    assert_eq!(texts, vec!["Mark drinks green tea"]);
    assert!(hits.iter().all(|hit| hit.score > 0.0), "{hits:?}");
    // A query that shares no slot with any fact finds nothing.
    for text in ["Mark drinks green tea", unlike] {
        let likeness =
            littleguy_core::embed::cosine(&hashing.vector("zebra"), &hashing.vector(text));
        assert!(likeness <= 0.0, "the setup needs no likeness to {text}");
    }
    let none = store
        .recall(&recall("zebra", vec![RecallKind::Fact]))
        .await
        .unwrap();
    assert_eq!(none, Vec::new());
}

/// Issue 130: a hit of another scope does not end the search. The search
/// asks for more until it finds the fact of the own scope.
#[tokio::test]
async fn a_recall_searches_past_the_hits_of_another_scope() {
    let store = store().await;
    let other = MemoryScope::new("agent:assistant/ana");
    for n in 0..40 {
        store
            .apply(
                &other,
                add(&format!("tea tea {n}")),
                &EditKey::new(format!("a{n}")),
            )
            .await
            .unwrap();
    }
    store
        .apply(
            &scope(),
            add("Mark once had tea in a long and quiet morning"),
            &EditKey::new("m"),
        )
        .await
        .unwrap();
    let hits = store
        .recall(&recall("tea", vec![RecallKind::Fact]))
        .await
        .unwrap();
    let texts: Vec<&str> = hits.iter().map(|hit| hit.text.as_str()).collect();
    assert_eq!(texts, vec!["Mark once had tea in a long and quiet morning"]);
}

/// A search for now keeps the removed fact out.
#[tokio::test]
async fn a_recall_of_now_keeps_out_a_removed_fact() {
    let store = store().await;
    store
        .apply(
            &scope(),
            add("my allergy is penicillin"),
            &EditKey::new("k1"),
        )
        .await
        .unwrap();
    store
        .apply(&scope(), remove("penicillin"), &EditKey::new("k2"))
        .await
        .unwrap();
    let mut now = recall("allergy penicillin", vec![RecallKind::Fact]);
    now.window = Window::Now;
    assert_eq!(store.recall(&now).await.unwrap(), Vec::new());
}

#[tokio::test]
async fn recall_as_of_a_past_time_finds_the_old_fact() {
    let store = store().await;
    store
        .apply(
            &scope(),
            add("The owner lives in Lisbon"),
            &EditKey::new("k1"),
        )
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let then = now_ms();
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    store
        .apply(&scope(), remove("Lisbon"), &EditKey::new("k2"))
        .await
        .unwrap();
    let now_hits = store
        .recall(&recall(
            "where does the owner live Lisbon",
            vec![RecallKind::Fact],
        ))
        .await
        .unwrap();
    let removed = now_hits
        .iter()
        .find(|hit| hit.text.contains("Lisbon"))
        .expect("a search with no time finds the removed fact");
    assert!(!removed.current);
    let mut past = recall("where does the owner live Lisbon", vec![RecallKind::Fact]);
    past.window = Window::Then(then);
    let past_hits = store.recall(&past).await.unwrap();
    assert_eq!(
        past_hits
            .iter()
            .filter(|hit| hit.text.contains("Lisbon"))
            .count(),
        1,
        "both searches find the fact, and it counts once"
    );
    let lisbon = past_hits
        .iter()
        .find(|hit| hit.text.contains("Lisbon"))
        .expect("the fact as it was then");
    assert!(!lisbon.current, "the fact is gone now");
}

#[tokio::test]
async fn an_evicted_episode_stays_for_recall() {
    let store = store().await;
    store
        .append(
            &log_scope(),
            &EditKey::new("a1"),
            episode("e1", "booked the dentist for Tuesday"),
            1,
        )
        .await
        .unwrap();
    store
        .append(
            &log_scope(),
            &EditKey::new("a2"),
            episode("e2", "the weather in Porto is mild"),
            1,
        )
        .await
        .unwrap();
    let log = EpisodeStore::load(&store, &log_scope()).await.unwrap();
    let ids: Vec<&str> = log.episodes().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, vec!["e2"], "the log evicted e1");
    let hits = store
        .recall(&recall("dentist Tuesday", vec![RecallKind::Episode]))
        .await
        .unwrap();
    assert_eq!(hits[0].text, "booked the dentist for Tuesday");
    assert_eq!(hits[0].kind, RecallKind::Episode);
    assert_eq!(hits[0].at_ms, 1_700_000_000_000);
}

#[tokio::test]
async fn recall_keeps_to_its_scope_and_kinds() {
    let store = store().await;
    let other = MemoryScope::new("other");
    store
        .apply(&other, add("secret tea"), &EditKey::new("k1"))
        .await
        .unwrap();
    store
        .apply(&scope(), add("plain tea"), &EditKey::new("k1"))
        .await
        .unwrap();
    store
        .append(
            &log_scope(),
            &EditKey::new("a1"),
            episode("e1", "tea talk"),
            10,
        )
        .await
        .unwrap();
    let all = store.recall(&recall("tea", Vec::new())).await.unwrap();
    assert!(all.iter().all(|hit| hit.text != "secret tea"));
    assert!(all.iter().any(|hit| hit.kind == RecallKind::Fact));
    assert!(all.iter().any(|hit| hit.kind == RecallKind::Episode));
    let facts = store
        .recall(&recall("tea", vec![RecallKind::Fact]))
        .await
        .unwrap();
    assert!(facts.iter().all(|hit| hit.kind == RecallKind::Fact));
    let empty = store.recall(&recall("  ", Vec::new())).await.unwrap_err();
    assert_eq!(empty.kind(), ErrorKind::Tool);
}

#[tokio::test]
async fn an_episode_clear_forgets_the_episodes() {
    let store = store().await;
    store
        .append(
            &log_scope(),
            &EditKey::new("a1"),
            episode("e1", "tea talk"),
            10,
        )
        .await
        .unwrap();
    let first = EpisodeStore::clear(&store, &log_scope(), &EditKey::new("c1"))
        .await
        .unwrap();
    let retry = EpisodeStore::clear(&store, &log_scope(), &EditKey::new("c1"))
        .await
        .unwrap();
    assert_eq!(first.episodes, 1);
    assert_eq!(retry, first);
    let log = EpisodeStore::load(&store, &log_scope()).await.unwrap();
    assert!(log.is_empty());
    assert_eq!(log.generation(), 1);
    let hits = store
        .recall(&recall("tea talk", vec![RecallKind::Episode]))
        .await
        .unwrap();
    assert_eq!(hits, Vec::new());
    let stale = PassMark {
        key: EditKey::new("p1"),
        generation: 0,
        episodes: vec![String::from("e1")],
        dropped: 0,
        facts: Vec::new(),
    };
    assert!(!store.mark(&log_scope(), stale).await.unwrap());
}

/// An embedder that always fails.
#[derive(Debug)]
struct Broken;

impl Embedder for Broken {
    fn name(&self) -> &'static str {
        "hashing"
    }

    fn dimensions(&self) -> u32 {
        64
    }

    fn embed<'a>(
        &'a self,
        _texts: &'a [String],
    ) -> BoxFuture<'a, Result<Vec<Vec<f32>>, AgentError>> {
        Box::pin(std::future::ready(Err(AgentError::new(
            ErrorKind::Unavailable,
            "down",
        ))))
    }
}

#[tokio::test]
async fn an_edit_lands_when_the_embedder_fails_and_the_fill_embeds_it_later() {
    let settings = super::reembed::Settings {
        batch: 64,
        tries: 2,
        first_wait: std::time::Duration::from_millis(1),
        max_wait: std::time::Duration::from_millis(1),
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DIRECTORY);
    {
        let store = AletheiaStores::open(&path, Arc::new(Broken), TEST_HISTORY)
            .await
            .unwrap();
        store
            .apply(&scope(), add("tea"), &EditKey::new("k1"))
            .await
            .unwrap();
        store
            .append(
                &log_scope(),
                &EditKey::new("a1"),
                episode("e1", "tea talk"),
                10,
            )
            .await
            .unwrap();
        assert_eq!(entries(&store).await, vec![String::from("tea")]);
        assert!(store.fill(&settings).await.is_err());
    }
    let store = AletheiaStores::open(&path, embedder(), TEST_HISTORY)
        .await
        .unwrap();
    assert_eq!(store.fill(&settings).await.unwrap(), 2);
    assert_eq!(store.fill(&settings).await.unwrap(), 0);
    let hits = store.recall(&recall("tea", Vec::new())).await.unwrap();
    assert_eq!(hits.len(), 2);
}

#[tokio::test]
async fn another_model_of_the_same_dimensions_waits_for_the_fill() {
    #[derive(Debug)]
    struct Renamed(HashingEmbedder);
    impl Embedder for Renamed {
        fn name(&self) -> &'static str {
            "renamed"
        }
        fn dimensions(&self) -> u32 {
            self.0.dimensions()
        }
        fn embed<'a>(
            &'a self,
            texts: &'a [String],
        ) -> BoxFuture<'a, Result<Vec<Vec<f32>>, AgentError>> {
            self.0.embed(texts)
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DIRECTORY);
    {
        let store = AletheiaStores::open(&path, embedder(), TEST_HISTORY)
            .await
            .unwrap();
        store
            .apply(&scope(), add("tea"), &EditKey::new("k1"))
            .await
            .unwrap();
    }
    let store = AletheiaStores::open(
        &path,
        Arc::new(Renamed(HashingEmbedder::new(64))),
        TEST_HISTORY,
    )
    .await
    .unwrap();
    let meta = store
        .db
        .read(|tx| find_one(tx, META, "kind", META))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(text(&meta, "embedder").as_deref(), Some("renamed"));
    // The old vectors came off at the open, and the fill embeds again.
    assert_eq!(store.health().await.unwrap().vectors, 0);
    assert_eq!(
        store
            .fill(&super::reembed::Settings::default())
            .await
            .unwrap(),
        1
    );
    assert_eq!(store.health().await.unwrap().vectors, 1);
    assert_eq!(
        store
            .recall(&recall("tea", Vec::new()))
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn the_rows_of_memory_db_move_in_once() {
    use crate::tests::now as ready;
    let sqlite = crate::SqliteStores::open_in_memory().unwrap();
    ready(sqlite.apply(&scope(), add("tea"), &EditKey::new("k1"))).unwrap();
    ready(sqlite.apply(&scope(), remove("cake"), &EditKey::new("k2"))).unwrap_err();
    ready(sqlite.append(
        &log_scope(),
        &EditKey::new("a1"),
        episode("e1", "tea talk"),
        10,
    ))
    .unwrap();
    ready(EpisodeStore::clear(
        &sqlite,
        &MemoryScope::new("old"),
        &EditKey::new("c1"),
    ))
    .unwrap();
    let rows = sqlite.memory_rows().unwrap();
    assert!(!rows.is_empty());

    let store = store().await;
    assert!(!store.imported().await.unwrap());
    assert!(store.import(rows.clone()).await.unwrap());
    assert!(
        !store.import(rows).await.unwrap(),
        "a second move writes nothing"
    );

    assert_eq!(entries(&store).await, vec![String::from("tea")]);
    let retry = store
        .apply(&scope(), remove("cake"), &EditKey::new("k2"))
        .await
        .unwrap_err();
    assert!(
        retry.message().contains("cake"),
        "the failure moved with its key"
    );
    let log = EpisodeStore::load(&store, &log_scope()).await.unwrap();
    assert_eq!(
        log,
        ready(EpisodeStore::load(&sqlite, &log_scope())).unwrap()
    );
    let cleared = EpisodeStore::clear(&store, &MemoryScope::new("old"), &EditKey::new("c1"))
        .await
        .unwrap();
    assert_eq!(cleared.episodes, 0);
    // The imported nodes get their embeddings from the background fill.
    assert_eq!(
        store
            .fill(&super::reembed::Settings::default())
            .await
            .unwrap(),
        2
    );
    let hits = store.recall(&recall("tea", Vec::new())).await.unwrap();
    assert_eq!(hits.len(), 2);
}

/// Issue 130: the digest sees each memory row, and no other row.
#[tokio::test]
async fn the_digest_of_memory_db_follows_its_memory_rows_only() {
    use crate::tests::now as ready;
    let sqlite = crate::SqliteStores::open_in_memory().unwrap();
    let empty = sqlite.memory_digest().unwrap();
    assert_eq!(empty, crate::EMPTY_MEMORY_DIGEST);
    sqlite.mark_sent("brief:1").unwrap();
    assert_eq!(
        sqlite.memory_digest().unwrap(),
        empty,
        "a row of another table does not count"
    );
    ready(sqlite.apply(&scope(), add("tea"), &EditKey::new("k1"))).unwrap();
    let tea = sqlite.memory_digest().unwrap();
    assert_ne!(tea, empty);
    assert_eq!(sqlite.memory_digest().unwrap(), tea, "the digest is stable");
    ready(sqlite.append(
        &log_scope(),
        &EditKey::new("a1"),
        episode("e1", "tea talk"),
        10,
    ))
    .unwrap();
    let logged = sqlite.memory_digest().unwrap();
    assert_ne!(logged, tea);
    ready(EpisodeStore::clear(
        &sqlite,
        &log_scope(),
        &EditKey::new("c1"),
    ))
    .unwrap();
    assert_ne!(sqlite.memory_digest().unwrap(), logged);

    // Another file with the same rows has the same digest.
    let other = crate::SqliteStores::open_in_memory().unwrap();
    ready(other.apply(&scope(), add("tea"), &EditKey::new("k1"))).unwrap();
    assert_eq!(other.memory_digest().unwrap(), tea);
}

/// Issue 130: a new block size changes no digest. Each start and reload
/// sets the sizes in `memory.db`, also on AletheiaDB.
#[test]
fn a_new_block_size_changes_no_digest() {
    use crate::tests::now as ready;
    let sqlite = crate::SqliteStores::open_in_memory().unwrap();
    ready(sqlite.apply(&scope(), add("tea"), &EditKey::new("k1"))).unwrap();
    let before = sqlite.memory_digest().unwrap();
    sqlite
        .set_limits(&[("memory", 12_345), ("user", 999)])
        .unwrap();
    assert_eq!(sqlite.memory_digest().unwrap(), before);
}

/// Issue 130: the digest does not depend on the order of the writes, and
/// a failed edit counts.
#[test]
fn the_digest_follows_the_rows_and_not_their_order() {
    use crate::tests::now as ready;
    let other = MemoryScope::new("agent:assistant/ana");
    let first = crate::SqliteStores::open_in_memory().unwrap();
    ready(first.apply(&scope(), add("tea"), &EditKey::new("k1"))).unwrap();
    ready(first.apply(&other, add("cake"), &EditKey::new("k2"))).unwrap();
    let second = crate::SqliteStores::open_in_memory().unwrap();
    ready(second.apply(&other, add("cake"), &EditKey::new("k2"))).unwrap();
    ready(second.apply(&scope(), add("tea"), &EditKey::new("k1"))).unwrap();
    let digest = first.memory_digest().unwrap();
    assert_eq!(second.memory_digest().unwrap(), digest);
    ready(first.apply(&scope(), remove("pie"), &EditKey::new("k3"))).unwrap_err();
    assert_ne!(
        first.memory_digest().unwrap(),
        digest,
        "a failed edit counts"
    );
}

/// Issue 130: the store keeps the last digest that it gets.
#[tokio::test]
async fn the_store_keeps_the_digest_of_the_move() {
    let store = store().await;
    assert_eq!(store.moved_digest().await.unwrap(), None);
    store.set_moved_digest("abc").await.unwrap();
    assert_eq!(store.moved_digest().await.unwrap().as_deref(), Some("abc"));
    store.set_moved_digest("def").await.unwrap();
    assert_eq!(store.moved_digest().await.unwrap().as_deref(), Some("def"));
}

#[tokio::test]
async fn a_start_with_no_memory_db_records_the_move() {
    let store = store().await;
    store.mark_imported().await.unwrap();
    assert!(store.imported().await.unwrap());
}

#[tokio::test]
async fn the_debug_output_shows_no_entry() {
    let store = store().await;
    store
        .apply(&scope(), add("private thing"), &EditKey::new("k1"))
        .await
        .unwrap();
    let text = format!("{store:?}");
    assert!(!text.contains("private"));
    assert!(text.contains("hashing"));
}

#[test]
fn changes_are_a_multiset_difference() {
    let mut before = MemoryBlock::defaults();
    before[0].entries = vec!["a".into(), "a".into(), "b".into()];
    let mut after = before.clone();
    after[0].entries = vec!["a".into(), "c".into()];
    let diff = changes(&before, &after);
    let texts = |list: &[FactEntry]| list.iter().map(|e| e.text.clone()).collect::<Vec<_>>();
    assert_eq!(texts(&diff.removed), vec!["a", "b"]);
    assert_eq!(texts(&diff.added), vec!["c"]);
}

#[test]
fn an_undecodable_error_keeps_its_kind_through_a_transaction() {
    let error = agent(&decode_in_tx("bad json"));
    assert_eq!(error.kind(), ErrorKind::Decode);
    let other = agent(&AletheiaDbError::InvalidInput("other".to_owned()));
    assert_eq!(other.kind(), ErrorKind::Unavailable);
}

#[test]
fn the_directory_sits_beside_the_database() {
    assert_eq!(
        path_for(Path::new("/data/lg.db")),
        Path::new("/data/memory.aletheia")
    );
    assert_eq!(path_for(Path::new("lg.db")), Path::new("memory.aletheia"));
}

/// One step of the memory property.
#[derive(Debug, Clone)]
enum Step {
    Edit { op: MemoryOp, key: u8 },
    Clear,
}

fn step() -> impl Strategy<Value = Step> {
    let text = prop::sample::select(vec!["tea", "coffee", "tea and cake", " ", "x"]);
    let block = prop::sample::select(vec!["memory", "user", "nope"]);
    let op = (0..3_u8, block, text.clone(), text).prop_map(|(kind, block, old, text)| {
        let block = String::from(block);
        match kind {
            0 => MemoryOp::Add {
                block,
                text: String::from(text),
            },
            1 => MemoryOp::Replace {
                block,
                old: String::from(old),
                text: String::from(text),
            },
            _ => MemoryOp::Remove {
                block,
                old: String::from(old),
            },
        }
    });
    prop_oneof![
        9 => (op, 0..6_u8).prop_map(|(op, key)| Step::Edit { op, key }),
        1 => Just(Step::Clear),
    ]
}

/// One step of the episode property.
#[derive(Debug, Clone)]
enum LogStep {
    Append {
        key: u8,
        id: u8,
        max: u32,
    },
    Mark {
        key: u8,
        generation: u64,
        ids: Vec<u8>,
        dropped: u64,
        fact: u8,
    },
    Clear {
        key: u8,
    },
}

fn log_step() -> impl Strategy<Value = LogStep> {
    prop_oneof![
        6 => (0..12_u8, 0..8_u8, 1..5_u32).prop_map(|(key, id, max)| LogStep::Append { key, id, max }),
        3 => (0..12_u8, 0..2_u64, prop::collection::vec(0..8_u8, 0..4), 0..2_u64, 0..3_u8)
            .prop_map(|(key, generation, ids, dropped, fact)| LogStep::Mark {
                key,
                generation,
                ids,
                dropped,
                fact,
            }),
        1 => (0..12_u8).prop_map(|key| LogStep::Clear { key }),
    ]
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// The AletheiaDB store answers every edit as the engine's own store
    /// does.
    #[test]
    fn the_aletheia_store_matches_the_engine_memory_store(
        steps in prop::collection::vec(step(), 1..30),
    ) {
        runtime().block_on(async {
            let ours = store().await;
            let engine = InMemoryMemoryStore::new();
            for step in steps {
                match step {
                    Step::Edit { op, key } => {
                        let key = EditKey::new(format!("k{key}"));
                        let a = ours.apply(&scope(), op.clone(), &key).await;
                        let b = engine.apply(&scope(), op, &key).await;
                        prop_assert_eq!(a.is_ok(), b.is_ok());
                        if let (Ok(a), Ok(b)) = (a, b) {
                            prop_assert_eq!(a, b);
                        }
                    }
                    Step::Clear => {
                        MemoryStore::clear(&ours, &scope()).await.unwrap();
                        MemoryStore::clear(&engine, &scope()).await.unwrap();
                    }
                }
                prop_assert_eq!(
                    MemoryStore::load(&ours, &scope()).await.unwrap(),
                    MemoryStore::load(&engine, &scope()).await.unwrap()
                );
            }
            Ok(())
        })?;
    }

    /// The split episode log answers every change as the engine's own
    /// store does.
    #[test]
    fn the_aletheia_store_matches_the_engine_episode_store(
        steps in prop::collection::vec(log_step(), 1..30),
    ) {
        runtime().block_on(async {
            let ours = store().await;
            let engine = InMemoryEpisodeStore::default();
            for step in steps {
                match step {
                    LogStep::Append { key, id, max } => {
                        let key = EditKey::new(format!("a{key}"));
                        let item = episode(&format!("e{id}"), &format!("answer {id}"));
                        let a = ours.append(&scope(), &key, item.clone(), max).await.unwrap();
                        let b = engine.append(&scope(), &key, item, max).await.unwrap();
                        prop_assert_eq!(a, b);
                    }
                    LogStep::Mark { key, generation, ids, dropped, fact } => {
                        let mark = PassMark {
                            key: EditKey::new(format!("p{key}")),
                            generation,
                            episodes: ids.iter().map(|id| format!("e{id}")).collect(),
                            dropped,
                            facts: vec![format!("fact {fact}")],
                        };
                        let a = ours.mark(&scope(), mark.clone()).await.unwrap();
                        let b = engine.mark(&scope(), mark).await.unwrap();
                        prop_assert_eq!(a, b);
                    }
                    LogStep::Clear { key } => {
                        let key = EditKey::new(format!("c{key}"));
                        let a = EpisodeStore::clear(&ours, &scope(), &key).await.unwrap();
                        let b = EpisodeStore::clear(&engine, &scope(), &key).await.unwrap();
                        prop_assert_eq!(a, b);
                    }
                }
                prop_assert_eq!(
                    EpisodeStore::load(&ours, &scope()).await.unwrap(),
                    EpisodeStore::load(&engine, &scope()).await.unwrap()
                );
            }
            Ok(())
        })?;
    }
}

/// The log that the store keeps from its last write, checked against a
/// fresh read of the store. `None` when it keeps none.
async fn written_matches_the_store(store: &AletheiaStores) -> Option<String> {
    let writer = store.writer.lock().await;
    let written = writer.as_ref()?;
    let scope = written.scope.clone();
    let read = store.read_log(&scope).await.unwrap();
    assert_eq!(
        written.stored, read,
        "the kept log of {scope} is the stored log"
    );
    assert_eq!(
        Parts::of(&written.log).unwrap(),
        read.parts,
        "the kept episode log of {scope} makes the stored parts"
    );
    drop(writer);
    Some(scope)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// The log that a change keeps for the next change is always the log
    /// that a read of the store gives, across two scopes, evictions, marks,
    /// clears and episodes that come back.
    #[test]
    fn the_kept_log_is_the_stored_log(
        steps in prop::collection::vec((log_step(), any::<bool>()), 1..30),
    ) {
        runtime().block_on(async {
            let ours = store().await;
            let engine = InMemoryEpisodeStore::default();
            for (step, other) in steps {
                let here = if other { MemoryScope::new("other") } else { scope() };
                match step {
                    LogStep::Append { key, id, max } => {
                        let key = EditKey::new(format!("a{key}"));
                        let item = episode(&format!("e{id}"), &format!("answer {id}"));
                        let a = ours.append(&here, &key, item.clone(), max).await.unwrap();
                        let b = engine.append(&here, &key, item, max).await.unwrap();
                        prop_assert_eq!(a, b);
                    }
                    LogStep::Mark { key, generation, ids, dropped, fact } => {
                        let mark = PassMark {
                            key: EditKey::new(format!("p{key}")),
                            generation,
                            episodes: ids.iter().map(|id| format!("e{id}")).collect(),
                            dropped,
                            facts: vec![format!("fact {fact}")],
                        };
                        let a = ours.mark(&here, mark.clone()).await.unwrap();
                        let b = engine.mark(&here, mark).await.unwrap();
                        prop_assert_eq!(a, b);
                    }
                    LogStep::Clear { key } => {
                        let key = EditKey::new(format!("c{key}"));
                        let a = EpisodeStore::clear(&ours, &here, &key).await.unwrap();
                        let b = EpisodeStore::clear(&engine, &here, &key).await.unwrap();
                        prop_assert_eq!(a, b);
                    }
                }
                written_matches_the_store(&ours).await;
                for each in [scope(), MemoryScope::new("other")] {
                    prop_assert_eq!(
                        EpisodeStore::load(&ours, &each).await.unwrap(),
                        EpisodeStore::load(&engine, &each).await.unwrap()
                    );
                }
            }
            Ok(())
        })?;
    }
}

#[tokio::test]
async fn an_append_keeps_the_log_for_the_next_append() {
    let store = store().await;
    for n in 0..3 {
        store
            .append(
                &scope(),
                &EditKey::new(format!("a{n}")),
                episode(&format!("e{n}"), "op"),
                2,
            )
            .await
            .unwrap();
        assert_eq!(
            written_matches_the_store(&store).await.as_deref(),
            Some(scope().as_str()),
            "append {n} keeps its log"
        );
    }
    EpisodeStore::clear(&store, &scope(), &EditKey::new("c1"))
        .await
        .unwrap();
    assert_eq!(
        written_matches_the_store(&store).await,
        None,
        "a clear forgets the kept log"
    );
}

#[tokio::test]
async fn a_long_log_never_fills_the_versions_of_a_node() {
    // AletheiaDB keeps at most 1 000 versions of one node, so the log node
    // must not gain a version for each op.
    let store = store().await;
    for n in 0..1_100 {
        store
            .append(
                &scope(),
                &EditKey::new(format!("a{n}")),
                episode(&format!("e{n}"), "op"),
                50,
            )
            .await
            .unwrap();
    }
    let log = EpisodeStore::load(&store, &scope()).await.unwrap();
    assert_eq!(log.len(), 50);
}

/// The messages of `error` and each source below it, as `{:#}` of an
/// `anyhow::Error` joins them.
fn chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut next = error.source();
    while let Some(cause) = next {
        text = format!("{text}: {cause}");
        next = cause.source();
    }
    text
}

/// Issue 130: an open error prints its cause once in a chain.
#[test]
fn an_open_error_prints_its_cause_once() {
    use autumn_harvest_agent::ErrorKind;
    let decode = super::OpenError::from(AgentError::new(ErrorKind::Decode, "eight dimensions"));
    assert_eq!(chain(&decode), "[Decode] eight dimensions");
    let io = super::OpenError::from(std::io::Error::other("disk full"));
    assert_eq!(
        chain(&io),
        "the lock file of the memory directory does not open: disk full"
    );
    let moved = super::OpenError::from(super::reembed::MoveError::from(std::io::Error::other(
        "disk full",
    )));
    assert_eq!(chain(&moved), "the memory move failed on disk: disk full");
    let journal = super::reembed::MoveError::from(serde_json::from_str::<u8>("x").unwrap_err());
    assert_eq!(chain(&journal), journal.to_string());
    let db = super::reembed::MoveError::from(AletheiaDbError::InvalidInput("bad".into()));
    assert_eq!(chain(&db), db.to_string());
    let store = crate::StoreError::from(rusqlite::Error::InvalidQuery);
    assert_eq!(chain(&store), store.to_string());
    assert!(store.to_string().starts_with("the memory store failed: "));
}

/// ADR `memory-is-an-entity-graph`: a build without the entity graph
/// writes episodes with no mention. So its open resets the mention marker,
/// and the next build with the graph links those episodes.
#[cfg(not(feature = "entity-graph"))]
#[tokio::test]
async fn a_build_without_the_entity_graph_resets_the_mention_marker() {
    use graph::{ENTITIES, META, find_one, int};

    async fn marker(store: &AletheiaStores) -> i64 {
        store
            .db
            .read(|tx| Ok(find_one(tx, META, "kind", META)?.map_or(-1, |m| int(&m, ENTITIES))))
            .await
            .unwrap()
    }

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DIRECTORY);
    {
        let store = AletheiaStores::open(&path, embedder(), TEST_HISTORY)
            .await
            .unwrap();
        // A build with the entity graph recorded the mention layout.
        store
            .db
            .write(|tx| {
                let meta = find_one(tx, META, "kind", META)?.unwrap();
                put_version(
                    tx,
                    META,
                    "",
                    Some(&meta),
                    vec![(ENTITIES, Value::from(1))],
                    now()?,
                )
            })
            .await
            .unwrap();
        assert_eq!(marker(&store).await, 1);
    }
    let store = AletheiaStores::open(&path, embedder(), TEST_HISTORY)
        .await
        .unwrap();
    assert_eq!(marker(&store).await, 0);
}

/// ADR `memory-is-an-entity-graph`: a store that links no mention resets
/// the mention marker. A store that links them keeps it.
#[tokio::test]
async fn a_store_that_links_no_mentions_resets_the_marker() {
    use graph::{ENTITIES, META, find_one, int};

    async fn marker(store: &AletheiaStores) -> i64 {
        store
            .db
            .read(|tx| Ok(find_one(tx, META, "kind", META)?.map_or(-1, |m| int(&m, ENTITIES))))
            .await
            .unwrap()
    }

    let store = store().await;
    store.db.write(|tx| set_marker(tx, 1)).await.unwrap();
    store.mark_mentions(true).await.unwrap();
    assert_eq!(marker(&store).await, 1);
    store.mark_mentions(false).await.unwrap();
    assert_eq!(marker(&store).await, 0);
}

#[tokio::test]
async fn a_whole_entry_leaves_and_the_longer_one_that_holds_its_text_stays() {
    let store = store().await;
    let (short, long) = ("Mark likes tea", "Mark likes tea with a cat");
    for (key, text) in [("k1", long), ("k2", short)] {
        store
            .apply(&scope(), add(text), &EditKey::new(key))
            .await
            .unwrap();
    }
    // The engine cannot tell the two apart by this text.
    assert!(
        store
            .apply(&scope(), remove(short), &EditKey::new("k3"))
            .await
            .is_err()
    );
    let key = EditKey::new("k4");
    for _ in 0..2 {
        // The second call has the key of the first, and changes nothing.
        store
            .remove_whole(&scope(), "memory", short, &key)
            .await
            .unwrap();
        assert_eq!(entries(&store).await, [long]);
    }
    let part = store
        .remove_whole(&scope(), "memory", "Mark likes", &EditKey::new("k5"))
        .await;
    assert!(part.is_err());
    assert_eq!(entries(&store).await, [long]);
}

/// Applies `op` as a tracked edit under `key`. Returns its undo.
async fn tracked(store: &AletheiaStores, op: MemoryOp, key: &str) -> Option<MemoryUndo> {
    let labels = BTreeSet::from([String::from("outside")]);
    store
        .apply_tracked(&scope(), op, &EditKey::new(key), &labels)
        .await
        .unwrap()
        .undo
}

/// Takes the edit `writer` back under the key `u-<writer>`.
async fn undo(store: &AletheiaStores, undo: &MemoryUndo, writer: &str) -> MemoryUndone {
    let key = EditKey::new(format!("u-{writer}"));
    store
        .undo_edit(&scope(), undo, &EditKey::new(writer), &key)
        .await
        .unwrap()
}

#[tokio::test]
async fn an_undo_of_each_memory_edit_puts_the_blocks_and_the_facts_back() {
    let store = store().await;
    assert!(store.compensates());
    tracked(&store, add("tea"), "k0").await.unwrap();
    tracked(&store, add("rain"), "k1").await.unwrap();
    let edits = [add("snow"), replace("tea", "coffee"), remove("tea")];
    for (n, op) in edits.into_iter().enumerate() {
        let before = MemoryStore::load(&store, &scope()).await.unwrap();
        let key = format!("e{n}");
        let token = tracked(&store, op, &key).await.unwrap();
        // The undo and its retry give one answer, and one change.
        for _ in 0..2 {
            assert_eq!(undo(&store, &token, &key).await, MemoryUndone::Restored);
            let after = MemoryStore::load(&store, &scope()).await.unwrap();
            assert_eq!(after, before);
        }
        // The live facts are the entries, so a recall finds the same ones.
        let mut live: Vec<String> = store
            .db
            .read(|tx| {
                let facts = find_all(tx, FACT, "scope", scope().as_str())?;
                let live = facts.iter().filter(|fact| text(fact, "live").is_some());
                Ok(live.filter_map(|fact| text(fact, "text")).collect())
            })
            .await
            .unwrap();
        live.sort();
        assert_eq!(live, ["rain", "tea"]);
    }
}

#[tokio::test]
async fn a_retried_add_gives_its_undo_again() {
    let store = store().await;
    let first = tracked(&store, add("tea"), "k1").await;
    assert_eq!(first.as_ref().unwrap().change, MemoryChange::Appended);
    assert_eq!(tracked(&store, add("tea"), "k1").await, first);
    let same = tracked(&store, add("tea"), "k2").await.unwrap();
    assert_eq!(same.change, MemoryChange::Unchanged);
    assert_eq!(
        undo(&store, &same, "k2").await,
        MemoryUndone::AlreadyRestored
    );
    assert_eq!(entries(&store).await, ["tea"]);
}

/// A clear erases the memory for good, so no undo brings its text back.
#[tokio::test]
async fn an_undo_after_a_clear_brings_no_text_back() {
    let store = store().await;
    tracked(&store, add("secret"), "k0").await.unwrap();
    tracked(&store, add("other two"), "k1").await.unwrap();
    let removed = tracked(&store, remove("other"), "k2").await.unwrap();
    let replaced = tracked(&store, replace("secret", "plain"), "k3")
        .await
        .unwrap();
    MemoryStore::clear(&store, &scope()).await.unwrap();
    assert_eq!(undo(&store, &removed, "k2").await, MemoryUndone::Conflict);
    assert_eq!(undo(&store, &replaced, "k3").await, MemoryUndone::Conflict);
    assert_eq!(entries(&store).await, Vec::<String>::new());
}
