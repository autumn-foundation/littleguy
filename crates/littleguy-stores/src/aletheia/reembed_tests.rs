//! The move of the memory to an embedder of other dimensions (ADR
//! memory-moves-to-new-embeddings).

use std::sync::Mutex as StdMutex;
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
use std::time::Duration;

use autumn_harvest_agent::episode::EpisodeStore;
use autumn_harvest_agent::memory::{EditKey, MemoryStore};
use littleguy_core::embed::HashingEmbedder;
use littleguy_core::reembed::Phase;

use super::reembed::{self, MoveError, Settings};
use super::tests::{add, episode, log_scope, recall, remove, scope};
use super::*;
use crate::memory_health::Fill;

/// The old embedder: 64 dimensions.
fn old() -> Arc<dyn Embedder> {
    Arc::new(HashingEmbedder::new(64))
}

/// An embedder of 32 dimensions that counts its calls and the texts of
/// each. The first `fail` calls fail with `kind`.
#[derive(Debug)]
struct Scripted {
    inner: HashingEmbedder,
    calls: AtomicUsize,
    sizes: StdMutex<Vec<usize>>,
    fail: usize,
    kind: ErrorKind,
    /// Calls after this many fail too, with `kind`.
    stop_after: usize,
    /// The first call waits for this, when it is set.
    gate: Option<Arc<tokio::sync::Notify>>,
    /// A call with a text that holds this fails with `Provider`, as a
    /// provider refuses a text that it cannot embed.
    poison: Option<&'static str>,
}

impl Scripted {
    fn new() -> Self {
        Self {
            inner: HashingEmbedder::new(32),
            calls: AtomicUsize::new(0),
            sizes: StdMutex::new(Vec::new()),
            fail: 0,
            kind: ErrorKind::Authentication,
            stop_after: usize::MAX,
            gate: None,
            poison: None,
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(AtomicOrdering::SeqCst)
    }
}

impl Embedder for Scripted {
    fn name(&self) -> &'static str {
        "new-model"
    }
    fn dimensions(&self) -> u32 {
        32
    }
    fn embed<'a>(
        &'a self,
        texts: &'a [String],
    ) -> BoxFuture<'a, Result<Vec<Vec<f32>>, AgentError>> {
        let call = self.calls.fetch_add(1, AtomicOrdering::SeqCst);
        self.sizes.lock().unwrap().push(texts.len());
        if call < self.fail || call >= self.stop_after {
            let error = AgentError::new(self.kind, "scripted failure");
            return Box::pin(std::future::ready(Err(error)));
        }
        if let Some(poison) = self.poison
            && texts.iter().any(|text| text.contains(poison))
        {
            let error = AgentError::new(ErrorKind::Provider, "the endpoint answered 400");
            return Box::pin(std::future::ready(Err(error)));
        }
        if call == 0
            && let Some(gate) = self.gate.clone()
        {
            return Box::pin(async move {
                gate.notified().await;
                self.inner.embed(texts).await
            });
        }
        self.inner.embed(texts)
    }
}

fn quick(batch: usize) -> Settings {
    Settings {
        batch,
        tries: 5,
        first_wait: Duration::from_millis(1),
        max_wait: Duration::from_millis(4),
    }
}

async fn entries(store: &AletheiaStores) -> Vec<String> {
    MemoryStore::load(store, &scope())
        .await
        .unwrap()
        .into_iter()
        .find(|block| block.label == "memory")
        .unwrap()
        .entries
}

/// A directory of 64 dimensions with ten facts, one removed fact, one
/// replaced fact and two episodes. Returns its path and the facts.
async fn seeded(root: &Path) -> (PathBuf, Vec<String>) {
    let path = root.join(DIRECTORY);
    let store = AletheiaStores::open(&path, old(), 0).await.unwrap();
    for n in 0..10 {
        store
            .apply(
                &scope(),
                add(&format!("fact {n} about tea")),
                &EditKey::new(format!("k{n}")),
            )
            .await
            .unwrap();
    }
    store
        .apply(&scope(), remove("fact 9 about"), &EditKey::new("r"))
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
    store
        .append(
            &log_scope(),
            &EditKey::new("a2"),
            episode("e2", "rain talk"),
            10,
        )
        .await
        .unwrap();
    let facts = entries(&store).await;
    assert_eq!(facts.len(), 9);
    (path, facts)
}

fn backup_of(path: &Path) -> PathBuf {
    let journal = reembed::status(path).unwrap().unwrap();
    path.with_file_name(journal.backup)
}

/// Moves the memory of `path` to 32 dimensions. The move calls no
/// embedder.
async fn moved(path: &Path) {
    let embedder = Arc::new(Scripted::new());
    drop(
        AletheiaStores::open(path, embedder.clone(), 0)
            .await
            .unwrap(),
    );
    assert_eq!(embedder.calls(), 0);
}

/// Puts the disk back into the state of a crash before the switch ended.
/// The moved directory becomes the copy again. With `retired`, the old
/// directory stays the backup. Else it takes its name back. The journal
/// gets `phase`.
fn crash_before_the_end(path: &Path, retired: bool, phase: &str) {
    let backup = backup_of(path);
    let next = reembed::next_path(path);
    std::fs::rename(path, &next).unwrap();
    if !retired {
        std::fs::rename(&backup, path).unwrap();
    }
    let journal_path = reembed::journal_path(path);
    let mut journal: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&journal_path).unwrap()).unwrap();
    journal["phase"] = serde_json::Value::from(phase);
    std::fs::write(&journal_path, serde_json::to_vec(&journal).unwrap()).unwrap();
}

#[tokio::test]
async fn a_new_length_moves_every_fact_and_keeps_a_backup() {
    let root = tempfile::tempdir().unwrap();
    let (path, facts) = seeded(root.path()).await;
    assert!(reembed::status(&path).unwrap().is_none());
    let embedder = Arc::new(Scripted::new());
    let store = AletheiaStores::open(&path, embedder.clone(), 0)
        .await
        .unwrap();
    assert_eq!(entries(&store).await, facts);
    // The open calls no embedder: each node waits for the fill.
    assert_eq!(embedder.calls(), 0);
    let journal = reembed::status(&path).unwrap().unwrap();
    assert_eq!(journal.phase, Phase::Done);
    assert_eq!(journal.from.name, "hashing");
    assert_eq!(journal.from.dimensions, 64);
    assert_eq!(journal.to.dimensions, 32);
    // Ten facts and two episodes held an old vector. The removed fact
    // counts too: its node stays, with its valid time ended.
    assert_eq!(journal.total, 12);
    assert_eq!(journal.done, 12);
    assert_eq!(journal.waiting, Some(12));
    assert!(!reembed::next_path(&path).exists());

    // Twelve nodes in batches of four.
    assert_eq!(store.fill(&quick(4)).await.unwrap(), 12);
    assert_eq!(embedder.calls(), 3);
    let hits = store.recall(&recall("tea", Vec::new())).await.unwrap();
    assert_ne!(hits.len(), 0);
    let health = store.health().await.unwrap();
    assert_eq!(health.vectors, 12);
    assert_eq!(
        (
            health.embedding.running,
            health.embedding.waiting,
            health.embedding.done
        ),
        (false, 12, 12)
    );
    drop(store);

    // The backup is the old directory, whole, at the old length.
    let backup = backup_of(&path);
    let old_store = AletheiaStores::open(&backup, old(), 0).await.unwrap();
    assert_eq!(entries(&old_store).await, facts);
    drop(old_store);

    // A second start opens the new directory, and nothing waits.
    let again = Arc::new(Scripted::new());
    let store = AletheiaStores::open(&path, again.clone(), 0).await.unwrap();
    assert_eq!(entries(&store).await, facts);
    assert_eq!(store.fill(&quick(4)).await.unwrap(), 0);
    assert_eq!(again.calls(), 0);
    // A new fact embeds alone.
    store
        .apply(&scope(), add("a new fact"), &EditKey::new("new"))
        .await
        .unwrap();
    assert_eq!(again.calls(), 1);
}

#[tokio::test]
async fn a_crash_before_the_check_resumes_at_the_next_start() {
    let root = tempfile::tempdir().unwrap();
    let (path, facts) = seeded(root.path()).await;
    moved(&path).await;
    crash_before_the_end(&path, false, "embedding");
    let embedder = Arc::new(Scripted::new());
    let store = AletheiaStores::open(&path, embedder.clone(), 0)
        .await
        .unwrap();
    assert_eq!(embedder.calls(), 0);
    assert_eq!(entries(&store).await, facts);
    let journal = reembed::status(&path).unwrap().unwrap();
    assert_eq!((journal.phase, journal.error), (Phase::Done, None));
    assert!(backup_of(&path).exists());
}

#[tokio::test]
async fn the_old_model_rolls_an_unchecked_move_back() {
    let root = tempfile::tempdir().unwrap();
    let (path, facts) = seeded(root.path()).await;
    moved(&path).await;
    crash_before_the_end(&path, false, "embedding");
    let store = AletheiaStores::open(&path, old(), 0).await.unwrap();
    assert_eq!(entries(&store).await, facts);
    assert!(!reembed::next_path(&path).exists());
    let journal = reembed::status(&path).unwrap().unwrap();
    assert!(journal.rolled_back);
    assert_eq!(journal.phase, Phase::Done);
    assert!(!backup_of(&path).exists());
    // The old vectors stayed, so nothing waits.
    assert_eq!(store.fill(&quick(4)).await.unwrap(), 0);
}

#[tokio::test]
async fn a_rate_limit_halves_the_batch_and_waits() {
    let root = tempfile::tempdir().unwrap();
    let (path, facts) = seeded(root.path()).await;
    moved(&path).await;
    let mut limited = Scripted::new();
    limited.fail = 2;
    limited.kind = ErrorKind::RateLimited;
    let limited = Arc::new(limited);
    let store = AletheiaStores::open(&path, limited.clone(), 0)
        .await
        .unwrap();
    assert_eq!(store.fill(&quick(8)).await.unwrap(), 12);
    assert_eq!(entries(&store).await, facts);
    let sizes = limited.sizes.lock().unwrap().clone();
    assert_eq!(&sizes[..3], &[8, 4, 2], "{sizes:?}");
}

#[tokio::test]
async fn a_rate_limit_that_never_ends_stops_the_pass_and_keeps_serving() {
    let root = tempfile::tempdir().unwrap();
    let (path, facts) = seeded(root.path()).await;
    moved(&path).await;
    let mut limited = Scripted::new();
    limited.fail = usize::MAX;
    limited.kind = ErrorKind::RateLimited;
    let limited = Arc::new(limited);
    let store = AletheiaStores::open(&path, limited.clone(), 0)
        .await
        .unwrap();
    let error = store.fill(&quick(8)).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::RateLimited);
    assert_eq!(limited.calls(), 5);
    let fill = store.health().await.unwrap().embedding;
    assert!(!fill.running);
    assert_eq!((fill.waiting, fill.done), (12, 0));
    assert!(fill.last_error.is_some());
    // The memory still reads and writes.
    assert_eq!(entries(&store).await, facts);
    store
        .apply(
            &scope(),
            add("written while the fill fails"),
            &EditKey::new("w"),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn a_text_that_the_provider_refuses_waits_and_the_rest_fill() {
    let root = tempfile::tempdir().unwrap();
    let (path, _) = seeded(root.path()).await;
    moved(&path).await;
    let mut picky = Scripted::new();
    picky.poison = Some("fact 3 about");
    let picky = Arc::new(picky);
    let store = AletheiaStores::open(&path, picky.clone(), 0).await.unwrap();
    // Eleven of the twelve fill. The pass splits the batch down to the one
    // text that the provider refuses, and that text waits.
    assert_eq!(store.fill(&quick(8)).await.unwrap(), 11);
    let fill = store.health().await.unwrap().embedding;
    assert_eq!((fill.waiting, fill.done, fill.skipped), (12, 11, 1));
    assert_eq!(fill.last_error, None);
    assert!(
        fill.skip_error
            .as_deref()
            .is_some_and(|error| error.contains("400"))
    );
    // The next pass tries the refused text again, and only it.
    assert_eq!(store.fill(&quick(8)).await.unwrap(), 0);
    let fill = store.health().await.unwrap().embedding;
    assert_eq!((fill.waiting, fill.skipped), (1, 1));
}

#[tokio::test]
async fn a_provider_that_refuses_every_text_stops_the_pass() {
    let root = tempfile::tempdir().unwrap();
    let (path, _) = seeded(root.path()).await;
    moved(&path).await;
    let mut refuses = Scripted::new();
    refuses.fail = usize::MAX;
    refuses.kind = ErrorKind::Provider;
    let refuses = Arc::new(refuses);
    let store = AletheiaStores::open(&path, refuses.clone(), 0)
        .await
        .unwrap();
    // A wrong model or URL refuses each text. The pass stops after a few
    // single texts fail in a row, so the health shows the error and the
    // pass does not call the provider once for each node.
    let error = store.fill(&quick(8)).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Provider);
    assert!(refuses.calls() < 12, "{} calls", refuses.calls());
    let fill = store.health().await.unwrap().embedding;
    assert!(fill.last_error.is_some());
}

#[tokio::test]
async fn a_write_does_not_wait_for_the_fill() {
    let root = tempfile::tempdir().unwrap();
    let (path, _) = seeded(root.path()).await;
    moved(&path).await;
    let gate = Arc::new(tokio::sync::Notify::new());
    let mut slow = Scripted::new();
    slow.gate = Some(Arc::clone(&gate));
    let slow = Arc::new(slow);
    let store = Arc::new(AletheiaStores::open(&path, slow.clone(), 0).await.unwrap());
    let filling = tokio::spawn({
        let store = Arc::clone(&store);
        async move { store.fill(&quick(4)).await }
    });
    // The first call of the fill holds until the gate opens.
    while slow.calls() == 0 {
        tokio::task::yield_now().await;
    }
    assert!(store.health().await.unwrap().embedding.running);
    let (in_scope, key) = (scope(), EditKey::new("w"));
    let write = store.apply(&in_scope, add("a write in the fill"), &key);
    tokio::time::timeout(Duration::from_secs(5), write)
        .await
        .expect("the write waited for the fill")
        .unwrap();
    // A second pass does not start beside the first.
    assert_eq!(store.fill(&quick(4)).await.unwrap(), 0);
    gate.notify_one();
    assert_eq!(filling.await.unwrap().unwrap(), 12);
    let fill: Fill = store.health().await.unwrap().embedding;
    assert_eq!((fill.running, fill.done), (false, 12));
    assert!(fill.finished_ms.is_some());
}

#[tokio::test]
async fn a_clear_during_the_fill_does_not_stop_it() {
    let root = tempfile::tempdir().unwrap();
    let (path, facts) = seeded(root.path()).await;
    moved(&path).await;
    let gate = Arc::new(tokio::sync::Notify::new());
    let mut slow = Scripted::new();
    slow.gate = Some(Arc::clone(&gate));
    let slow = Arc::new(slow);
    let store = Arc::new(AletheiaStores::open(&path, slow.clone(), 0).await.unwrap());
    // One batch holds every node, so the clear lands inside it.
    let filling = tokio::spawn({
        let store = Arc::clone(&store);
        async move { store.fill(&quick(64)).await }
    });
    while slow.calls() == 0 {
        tokio::task::yield_now().await;
    }
    EpisodeStore::clear(&*store, &log_scope(), &EditKey::new("c1"))
        .await
        .unwrap();
    gate.notify_one();
    let filled = filling.await.unwrap().unwrap();
    assert!((10..=12).contains(&filled), "{filled}");
    assert_eq!(entries(&store).await, facts);
    assert_eq!(store.fill(&quick(64)).await.unwrap(), 0);
}

#[tokio::test]
async fn a_crash_in_the_switch_finishes_at_the_next_start() {
    for retired in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let (path, facts) = seeded(root.path()).await;
        moved(&path).await;
        crash_before_the_end(&path, retired, "ready");
        // A checked copy goes forward, even when the config asks for the
        // old model again.
        let embedder = Arc::new(Scripted::new());
        let store = AletheiaStores::open(&path, embedder.clone(), 0)
            .await
            .unwrap();
        assert_eq!(entries(&store).await, facts, "retired {retired}");
        assert_eq!(embedder.calls(), 0);
        assert!(!reembed::next_path(&path).exists());
        assert!(backup_of(&path).exists());
        assert_eq!(reembed::status(&path).unwrap().unwrap().phase, Phase::Done);
    }
}

#[tokio::test]
async fn a_crash_in_the_copy_copies_again() {
    let root = tempfile::tempdir().unwrap();
    let (path, facts) = seeded(root.path()).await;
    moved(&path).await;
    // A part copy and a journal that says the copy runs.
    crash_before_the_end(&path, false, "copying");
    let next = reembed::next_path(&path);
    std::fs::remove_dir_all(next.join("wal")).unwrap();
    let store = AletheiaStores::open(&path, Arc::new(Scripted::new()), 0)
        .await
        .unwrap();
    assert_eq!(entries(&store).await, facts);
    assert_eq!(reembed::status(&path).unwrap().unwrap().phase, Phase::Done);
}

#[tokio::test]
async fn a_missing_memory_in_a_move_touches_nothing() {
    let root = tempfile::tempdir().unwrap();
    let (path, _) = seeded(root.path()).await;
    moved(&path).await;
    crash_before_the_end(&path, false, "embedding");
    let moved = root.path().join("elsewhere");
    std::fs::rename(&path, &moved).unwrap();
    let error = AletheiaStores::open(&path, Arc::new(Scripted::new()), 0)
        .await
        .unwrap_err();
    assert!(
        matches!(error, OpenError::Move(MoveError::Stuck(..))),
        "{error}"
    );
    assert!(reembed::next_path(&path).exists());
    assert!(moved.exists());
}

#[tokio::test]
async fn a_move_keeps_the_history_of_a_fact() {
    let root = tempfile::tempdir().unwrap();
    let (path, _) = seeded(root.path()).await;
    let store = AletheiaStores::open(&path, Arc::new(Scripted::new()), 8)
        .await
        .unwrap();
    // The removed fact is still a node with its text, with its valid time
    // ended.
    let removed = store
        .db
        .read(|tx| {
            Ok(find_all(tx, FACT, "kind", FACT)?
                .iter()
                .filter(|node| node.properties["text"] == "fact 9 about tea")
                .count())
        })
        .await
        .unwrap();
    assert_eq!(removed, 1);
}

#[tokio::test]
async fn a_node_with_no_text_drops_its_stale_vector() {
    let root = tempfile::tempdir().unwrap();
    let (path, facts) = seeded(root.path()).await;
    {
        let store = AletheiaStores::open(&path, old(), 0).await.unwrap();
        let stale = vec![0.125_f32; 64];
        store
            .db
            .write(move |tx| {
                tx.create_node(FACT, &props(FACT, "odd", vec![(EMBEDDING, vector(&stale))]))
                    .map(drop)
            })
            .await
            .unwrap();
    }
    let embedder = Arc::new(Scripted::new());
    let store = AletheiaStores::open(&path, embedder.clone(), 0)
        .await
        .unwrap();
    assert_eq!(entries(&store).await, facts);
    let journal = reembed::status(&path).unwrap().unwrap();
    assert_eq!(journal.total, 13);
    // The node with no text has nothing to embed, so the fill skips it,
    // and it does not wait.
    assert_eq!(journal.waiting, Some(12));
    assert_eq!(store.fill(&quick(4)).await.unwrap(), 12);
    assert_eq!(embedder.calls(), 3);
}

/// Issue #241: a node with no vector waits for the fill too, so the
/// journal counts it. Such nodes stay when an embedder returns vectors of
/// another length.
#[tokio::test]
async fn a_node_with_no_vector_counts_as_waiting() {
    let root = tempfile::tempdir().unwrap();
    let (path, facts) = seeded(root.path()).await;
    {
        let store = AletheiaStores::open(&path, old(), 0).await.unwrap();
        store
            .db
            .write(|tx| {
                for node in find_all(tx, FACT, "kind", FACT)?.iter().take(4) {
                    tx.update_node(node.id, &patch(vec![(EMBEDDING, Value::Null)]))?;
                }
                Ok(())
            })
            .await
            .unwrap();
    }
    let embedder = Arc::new(Scripted::new());
    let store = AletheiaStores::open(&path, embedder.clone(), 0)
        .await
        .unwrap();
    assert_eq!(entries(&store).await, facts);
    let journal = reembed::status(&path).unwrap().unwrap();
    // Eight nodes held an old vector. Twelve wait, as the fill finds.
    assert_eq!((journal.total, journal.done), (8, 8));
    assert_eq!(journal.waiting, Some(12));
    assert_eq!(store.fill(&quick(4)).await.unwrap(), 12);
}

/// Issue 129: a fact that the move from `memory.db` wrote keeps its
/// `undated` mark when the memory moves to new embeddings.
#[tokio::test]
async fn a_move_keeps_the_mark_of_an_undated_fact() {
    use crate::tests::now as ready;
    let sqlite = crate::SqliteStores::open_in_memory().unwrap();
    ready(sqlite.apply(&scope(), add("I prefer green tea"), &EditKey::new("k1"))).unwrap();
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join(DIRECTORY);
    let store = AletheiaStores::open(&path, old(), 0).await.unwrap();
    assert!(store.import(sqlite.memory_rows().unwrap()).await.unwrap());
    store.fill(&quick(4)).await.unwrap();
    drop(store);
    let store = AletheiaStores::open(&path, Arc::new(Scripted::new()), 0)
        .await
        .unwrap();
    assert_eq!(reembed::status(&path).unwrap().unwrap().phase, Phase::Done);
    store.fill(&quick(4)).await.unwrap();
    let mut past = recall("green tea", vec![RecallKind::Fact]);
    past.window = Window::Then(1);
    let hits = store.recall(&past).await.unwrap();
    assert_eq!(hits.len(), 1, "found as of a time long before the move");
    assert!(hits[0].undated);
}

/// Issue 130: a reopen and a move to new embeddings keep the digest of
/// the move from `memory.db`.
#[tokio::test]
async fn a_reopen_and_a_move_keep_the_digest_of_the_move() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join(DIRECTORY);
    let store = AletheiaStores::open(&path, old(), 0).await.unwrap();
    store
        .apply(&scope(), add("I prefer green tea"), &EditKey::new("k1"))
        .await
        .unwrap();
    store.set_moved_digest("abc").await.unwrap();
    drop(store);
    let store = AletheiaStores::open(&path, old(), 0).await.unwrap();
    assert_eq!(store.moved_digest().await.unwrap().as_deref(), Some("abc"));
    drop(store);
    let store = AletheiaStores::open(&path, Arc::new(Scripted::new()), 0)
        .await
        .unwrap();
    assert_eq!(reembed::status(&path).unwrap().unwrap().phase, Phase::Done);
    assert_eq!(store.moved_digest().await.unwrap().as_deref(), Some("abc"));
}
