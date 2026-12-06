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

#[tokio::test]
async fn a_new_length_moves_every_fact_and_keeps_a_backup() {
    let root = tempfile::tempdir().unwrap();
    let (path, facts) = seeded(root.path()).await;
    assert!(reembed::status(&path).unwrap().is_none());
    let embedder = Arc::new(Scripted::new());
    let store = AletheiaStores::open_with(&path, embedder.clone(), 0, &quick(4))
        .await
        .unwrap();
    assert_eq!(entries(&store).await, facts);
    // Twelve nodes in batches of four.
    assert_eq!(embedder.calls(), 3);
    let hits = store.recall(&recall("tea", Vec::new())).await.unwrap();
    assert_ne!(hits.len(), 0);
    let journal = reembed::status(&path).unwrap().unwrap();
    assert_eq!(journal.phase, Phase::Done);
    assert_eq!(journal.from.name, "hashing");
    assert_eq!(journal.from.dimensions, 64);
    assert_eq!(journal.to.dimensions, 32);
    // Ten facts and two episodes wait. The removed fact counts too: its
    // node stays, with its valid time ended.
    assert_eq!(journal.total, 12);
    assert_eq!(journal.done, 12);
    assert!(!reembed::next_path(&path).exists());
    drop(store);

    // The backup is the old directory, whole, at the old length.
    let backup = backup_of(&path);
    let old_store = AletheiaStores::open(&backup, old(), 0).await.unwrap();
    assert_eq!(entries(&old_store).await, facts);
    drop(old_store);

    // A second start opens the new directory and embeds nothing.
    let again = Arc::new(Scripted::new());
    let store = AletheiaStores::open_with(&path, again.clone(), 0, &quick(4))
        .await
        .unwrap();
    assert_eq!(entries(&store).await, facts);
    assert_eq!(again.calls(), 0);
    // A new fact embeds alone.
    store
        .apply(&scope(), add("a new fact"), &EditKey::new("new"))
        .await
        .unwrap();
    assert_eq!(again.calls(), 1);
}

#[tokio::test]
async fn an_interrupted_move_resumes_where_it_stopped() {
    let root = tempfile::tempdir().unwrap();
    let (path, facts) = seeded(root.path()).await;
    let mut broken = Scripted::new();
    broken.stop_after = 2;
    let error = AletheiaStores::open_with(&path, Arc::new(broken), 0, &quick(2))
        .await
        .unwrap_err();
    assert!(
        matches!(
            error,
            OpenError::Move(MoveError::Embed {
                done: 4,
                total: 12,
                ..
            })
        ),
        "{error}"
    );
    assert!(error.to_string().contains("roll back"), "{error}");
    let journal = reembed::status(&path).unwrap().unwrap();
    assert_eq!(journal.phase, Phase::Embedding);
    assert_eq!(journal.done, 4);
    assert!(journal.error.is_some());
    assert!(reembed::next_path(&path).exists());

    let embedder = Arc::new(Scripted::new());
    let store = AletheiaStores::open_with(&path, embedder.clone(), 0, &quick(2))
        .await
        .unwrap();
    // Eight nodes waited: four calls of two.
    assert_eq!(embedder.calls(), 4);
    assert_eq!(entries(&store).await, facts);
    let journal = reembed::status(&path).unwrap().unwrap();
    assert_eq!(
        (journal.phase, journal.done, journal.error),
        (Phase::Done, 12, None)
    );
}

#[tokio::test]
async fn the_old_model_rolls_an_unchecked_move_back() {
    let root = tempfile::tempdir().unwrap();
    let (path, facts) = seeded(root.path()).await;
    let mut broken = Scripted::new();
    broken.stop_after = 1;
    AletheiaStores::open_with(&path, Arc::new(broken), 0, &quick(2))
        .await
        .unwrap_err();
    let store = AletheiaStores::open(&path, old(), 0).await.unwrap();
    assert_eq!(entries(&store).await, facts);
    assert!(!reembed::next_path(&path).exists());
    let journal = reembed::status(&path).unwrap().unwrap();
    assert!(journal.rolled_back);
    assert_eq!(journal.phase, Phase::Done);
    assert!(!backup_of(&path).exists());
}

#[tokio::test]
async fn a_rate_limit_halves_the_batch_and_waits() {
    let root = tempfile::tempdir().unwrap();
    let (path, facts) = seeded(root.path()).await;
    let mut limited = Scripted::new();
    limited.fail = 2;
    limited.kind = ErrorKind::RateLimited;
    let limited = Arc::new(limited);
    let store = AletheiaStores::open_with(&path, limited.clone(), 0, &quick(8))
        .await
        .unwrap();
    assert_eq!(entries(&store).await, facts);
    let sizes = limited.sizes.lock().unwrap().clone();
    assert_eq!(&sizes[..3], &[8, 4, 2], "{sizes:?}");
}

#[tokio::test]
async fn a_rate_limit_that_never_ends_stops_the_move() {
    let root = tempfile::tempdir().unwrap();
    let (path, _) = seeded(root.path()).await;
    let mut limited = Scripted::new();
    limited.fail = usize::MAX;
    limited.kind = ErrorKind::RateLimited;
    let limited = Arc::new(limited);
    let error = AletheiaStores::open_with(&path, limited.clone(), 0, &quick(8))
        .await
        .unwrap_err();
    assert!(
        matches!(error, OpenError::Move(MoveError::Embed { done: 0, .. })),
        "{error}"
    );
    assert_eq!(limited.calls(), 5);
}

/// Puts the disk back into the state of a crash in the switch: `retired`
/// says whether the old directory had become the backup.
fn crash_in_switch(path: &Path, retired: bool) {
    let backup = backup_of(path);
    let next = reembed::next_path(path);
    std::fs::rename(path, &next).unwrap();
    if !retired {
        std::fs::rename(&backup, path).unwrap();
    }
    let journal_path = reembed::journal_path(path);
    let mut journal: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&journal_path).unwrap()).unwrap();
    journal["phase"] = serde_json::Value::from("ready");
    std::fs::write(&journal_path, serde_json::to_vec(&journal).unwrap()).unwrap();
}

#[tokio::test]
async fn a_crash_in_the_switch_finishes_at_the_next_start() {
    for retired in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let (path, facts) = seeded(root.path()).await;
        drop(
            AletheiaStores::open_with(&path, Arc::new(Scripted::new()), 0, &quick(4))
                .await
                .unwrap(),
        );
        crash_in_switch(&path, retired);
        // A checked copy goes forward, even when the config asks for the
        // old model again.
        let embedder = Arc::new(Scripted::new());
        let store = AletheiaStores::open_with(&path, embedder.clone(), 0, &quick(4))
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
    let mut broken = Scripted::new();
    broken.stop_after = 0;
    AletheiaStores::open_with(&path, Arc::new(broken), 0, &quick(4))
        .await
        .unwrap_err();
    // A part copy and a journal that says the copy runs.
    let next = reembed::next_path(&path);
    std::fs::remove_dir_all(next.join("wal")).unwrap();
    let journal_path = reembed::journal_path(&path);
    let mut journal: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&journal_path).unwrap()).unwrap();
    journal["phase"] = serde_json::Value::from("copying");
    std::fs::write(&journal_path, serde_json::to_vec(&journal).unwrap()).unwrap();
    let store = AletheiaStores::open_with(&path, Arc::new(Scripted::new()), 0, &quick(4))
        .await
        .unwrap();
    assert_eq!(entries(&store).await, facts);
}

#[tokio::test]
async fn a_missing_memory_in_a_move_touches_nothing() {
    let root = tempfile::tempdir().unwrap();
    let (path, _) = seeded(root.path()).await;
    let mut broken = Scripted::new();
    broken.stop_after = 0;
    AletheiaStores::open_with(&path, Arc::new(broken), 0, &quick(4))
        .await
        .unwrap_err();
    let moved = root.path().join("elsewhere");
    std::fs::rename(&path, &moved).unwrap();
    let error = AletheiaStores::open_with(&path, Arc::new(Scripted::new()), 0, &quick(4))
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
    let store = AletheiaStores::open_with(&path, Arc::new(Scripted::new()), 8, &quick(4))
        .await
        .unwrap();
    // The removed fact is still a node with its text, with its valid time
    // ended.
    let removed = store
        .db
        .read(|tx| {
            Ok(tx
                .find(FACT, "text", &Value::from("fact 9 about tea"))?
                .len())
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
    let store = AletheiaStores::open_with(&path, embedder.clone(), 0, &quick(4))
        .await
        .unwrap();
    assert_eq!(entries(&store).await, facts);
    assert_eq!(embedder.calls(), 3);
    let journal = reembed::status(&path).unwrap().unwrap();
    assert_eq!(journal.total, 13);
}
