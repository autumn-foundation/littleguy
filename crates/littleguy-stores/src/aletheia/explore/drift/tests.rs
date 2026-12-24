//! The `drift` view: the centres of a topic over time, through Kairos,
//! Aura and Thermos on a copy.

use std::sync::Arc;
use std::time::Duration;

use autumn_harvest_agent::memory::{EditKey, MemoryStore};
use littleguy_core::embed::{Embedder, HashingEmbedder};

use super::super::super::reembed::Settings;
use super::super::super::tests::{add, recall, remove, scope, store};
use super::super::super::{TEST_HISTORY, now_ms};
use super::*;
use crate::tests::now as ready;

/// The facts of the first era: a garden of vegetables.
const SOIL: [&str; 4] = [
    "the garden grows tomatoes in rich soil",
    "the garden grows basil beside the tomatoes in soil",
    "the garden soil needs compost for the tomatoes",
    "the garden tomatoes need water and soil every day",
];

/// The facts of the second era: a garden of machines.
const ROBOTS: [&str; 4] = [
    "the garden robot reads its sensors at night",
    "the garden robot runs code that a laptop sends",
    "the garden sensors report to the robot over radio",
    "the garden robot charges its battery from the sun",
];

async fn facts(store: &AletheiaStores, list: &[&str]) {
    for fact in list {
        store
            .apply(&scope(), add(fact), &EditKey::new(format!("add:{fact}")))
            .await
            .unwrap();
    }
}

fn query(now_ms: i64, buckets: usize) -> Drift {
    Drift {
        scopes: recall("", Vec::new()),
        topic: String::from("garden"),
        buckets,
        pool: 200,
        threshold: 0.1,
        limit: 3,
        now_ms,
    }
}

/// A store whose garden went through `eras`, and the time of its first
/// fact. Era `n` holds at the end of bucket `n` of `span` ms.
///
/// The store stamps each fact with the wall clock, so a slow runner can
/// write past the end of a bucket. Then it gives none.
async fn try_eras(eras: &[&[&str]], span: i64) -> Option<(AletheiaStores, i64)> {
    let store = store().await;
    let mut before: &[&str] = &[];
    let mut first = None;
    for (end, era) in (1..).zip(eras.iter().copied()) {
        for fact in before {
            store
                .apply(&scope(), remove(fact), &EditKey::new(format!("end:{fact}")))
                .await
                .unwrap();
        }
        facts(&store, era).await;
        before = era;
        let written = now_ms();
        let from = match first {
            Some(from) => from,
            None => {
                store
                    .drift(&query(written, eras.len()))
                    .await
                    .unwrap()
                    .from_ms?
            }
        };
        first = Some(from);
        let end_ms = from + end * span;
        if written >= end_ms {
            return None;
        }
        // The next era starts after the end of this bucket.
        while now_ms() <= end_ms {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    first.map(|from| (store, from))
}

/// A store whose garden went through `eras`, and the end of the last one.
/// Each era ends when the next one starts, and fills one bucket. A runner
/// too slow for one span gets a longer one.
async fn in_eras(eras: &[&[&str]]) -> (AletheiaStores, i64) {
    let mut span = 400;
    loop {
        if let Some((store, from)) = try_eras(eras, span).await {
            let count = i64::try_from(eras.len()).unwrap();
            return (store, from + count * span);
        }
        span *= 2;
        assert!(span < 60_000, "the writes of one era take over 30 s");
    }
}

/// A store whose garden was soil, then became robots: the soil facts
/// ended when the robots came.
async fn two_eras() -> (AletheiaStores, i64) {
    in_eras(&[&SOIL, &ROBOTS]).await
}

#[tokio::test]
async fn a_topic_that_changed_its_facts_jumps_once_with_its_new_facts() {
    let (store, now) = two_eras().await;
    let found = store.drift(&query(now, 2)).await.unwrap();
    assert!(!found.insufficient, "{found:?}");
    assert_eq!((found.pool, found.undated, found.waiting), (8, 0, 0));
    assert_eq!(found.buckets.len(), 2);
    let (first, second) = (&found.buckets[0], &found.buckets[1]);
    assert_eq!(
        (first.held, first.entered, first.left),
        (4, 4, 0),
        "{first:?}"
    );
    assert_eq!(
        (second.held, second.entered, second.left),
        (4, 4, 4),
        "{second:?}"
    );
    assert_eq!(second.end_ms, now);
    assert!(first.step.is_none());
    let net = found.net.unwrap();
    assert!(net > 0.1, "{found:?}");
    assert_eq!(second.step, Some(net));
    // Thermos walks one step between two unit vectors: their Euclidean
    // distance, which is the square root of twice the cosine distance.
    let path = found.path.unwrap();
    assert!((path - (2.0 * net).sqrt()).abs() < 1e-3, "{path} vs {net}");
    // One step is a straight line, so the path is the reach.
    assert!((path - found.reach.unwrap()).abs() < 1e-4, "{found:?}");
    // Aura: the mean of two centres lies between them.
    let divergence = found.divergence.unwrap();
    assert!(
        divergence > 0.0 && divergence < net,
        "{divergence} vs {net}"
    );
    assert_eq!(found.jumps.len(), 1, "{found:?}");
    let jump = &found.jumps[0];
    assert_eq!(jump.end_ms, now);
    assert!((jump.distance - net).abs() < 1e-3, "{jump:?}");
    assert_eq!((jump.rows.len(), jump.more), (3, 1));
    // The rows are robots that stand now: an ended soil fact never shows.
    for hit in &jump.rows {
        assert!(hit.current, "{hit:?}");
        assert!(
            ROBOTS.iter().any(|fact| hit.text.starts_with(fact)),
            "{hit:?}"
        );
    }
    assert!(jump.rows.iter().all(|hit| !hit.text.contains("soil")));
}

/// Issue 507: a page that the assistant read must not move a topic.
#[tokio::test]
async fn outside_text_never_moves_a_topic() {
    let store = store().await;
    let start = now_ms();
    facts(&store, &SOIL).await;
    let took = u64::try_from(now_ms() - start).unwrap();
    tokio::time::sleep(Duration::from_millis(100.max(2 * took + 50))).await;
    let tagged: Vec<String> = ROBOTS.map(|fact| format!("{fact} [outside]")).into();
    let tagged: Vec<&str> = tagged.iter().map(String::as_str).collect();
    facts(&store, &tagged).await;
    let found = store.drift(&query(now_ms() + 50, 2)).await.unwrap();
    assert_eq!((found.pool, found.outside), (4, 4), "{found:?}");
    assert_eq!((found.undated, found.waiting), (0, 0));
    assert_eq!(found.jumps, Vec::new());
    assert!(found.net.unwrap().abs() < 1e-4, "{found:?}");
    assert_eq!(found.buckets[1].entered, 0, "{found:?}");
}

#[tokio::test]
async fn a_topic_that_holds_the_same_facts_does_not_move() {
    let store = store().await;
    let start = now_ms();
    facts(&store, &SOIL).await;
    // Every fact must fall in the first of three buckets, or a later bucket
    // holds more facts and its centre moves. The first bucket spans a third
    // of the time from the first fact to now. So the wait is at least twice
    // the time that the writes took: a slow runner writes slowly too.
    let took = u64::try_from(now_ms() - start).unwrap();
    tokio::time::sleep(Duration::from_millis(100.max(2 * took + 50))).await;
    let found = store.drift(&query(now_ms(), 3)).await.unwrap();
    assert!(!found.insufficient, "{found:?}");
    assert!(found.net.unwrap().abs() < 1e-4, "{found:?}");
    assert!(found.path.unwrap().abs() < 1e-3, "{found:?}");
    assert!(found.reach.unwrap().abs() < 1e-3, "{found:?}");
    assert!(found.divergence.unwrap().abs() < 1e-4, "{found:?}");
    assert_eq!(found.jumps, Vec::new());
}

#[tokio::test]
async fn too_little_to_compare_is_insufficient() {
    let store = store().await;
    // No fact on the topic.
    let empty = store.drift(&query(now_ms(), 2)).await.unwrap();
    assert!(empty.insufficient && empty.from_ms.is_none(), "{empty:?}");
    // Too few facts for a centre.
    facts(&store, &SOIL[..2]).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let few = store.drift(&query(now_ms(), 2)).await.unwrap();
    assert!(few.insufficient, "{few:?}");
    assert_eq!(few.buckets.len(), 2);
    assert!(few.buckets.iter().all(|bucket| !bucket.centred));
    // A span shorter than the buckets.
    facts(&store, &SOIL[2..]).await;
    let from = store
        .drift(&query(now_ms(), 2))
        .await
        .unwrap()
        .from_ms
        .unwrap();
    let short = store.drift(&query(from + 1, 12)).await.unwrap();
    assert!(short.insufficient && short.buckets.is_empty(), "{short:?}");
    let error = store
        .drift(&Drift {
            topic: String::from("  "),
            ..query(now_ms(), 2)
        })
        .await
        .unwrap_err();
    assert_eq!(error.kind(), autumn_harvest_agent::ErrorKind::Tool);
}

#[tokio::test]
async fn drift_never_reads_a_scope_that_the_call_does_not_ask() {
    let store = store().await;
    let unasked = autumn_harvest_agent::memory::MemoryScope::new("agent:assistant/unasked");
    for fact in SOIL {
        store
            .apply(&unasked, add(fact), &EditKey::new(format!("u:{fact}")))
            .await
            .unwrap();
    }
    let found = store.drift(&query(now_ms() + 50, 2)).await.unwrap();
    assert_eq!((found.pool, found.insufficient), (0, true), "{found:?}");
}

/// The hashing embedder, but a text with `wait` gets a vector of the wrong
/// size, as a node that waits for the fill.
#[derive(Debug)]
struct Waiting(HashingEmbedder);

impl Embedder for Waiting {
    fn name(&self) -> &str {
        self.0.name()
    }

    fn dimensions(&self) -> u32 {
        self.0.dimensions()
    }

    fn embed<'a>(
        &'a self,
        texts: &'a [String],
    ) -> autumn_harvest_agent::model::BoxFuture<'a, Result<Vec<Vec<f32>>, AgentError>> {
        Box::pin(async move {
            let mut vectors = self.0.embed(texts).await?;
            for (text, vector) in texts.iter().zip(&mut vectors) {
                if text.contains("wait") {
                    vector.truncate(3);
                }
            }
            Ok(vectors)
        })
    }
}

#[tokio::test]
async fn a_fact_with_no_add_time_or_no_vector_is_counted_and_left_out() {
    let store =
        AletheiaStores::open_in_memory(Arc::new(Waiting(HashingEmbedder::new(64))), TEST_HISTORY)
            .await
            .unwrap();
    // A move from `memory.db` goes only into an empty store.
    let sqlite = crate::SqliteStores::open_in_memory().unwrap();
    ready(sqlite.apply(
        &scope(),
        add("the garden was planted long ago"),
        &EditKey::new("old"),
    ))
    .unwrap();
    assert!(store.import(sqlite.memory_rows().unwrap()).await.unwrap());
    store.fill(&Settings::default()).await.unwrap();
    facts(&store, &["the garden waits for rain"]).await;
    let found = store.drift(&query(now_ms() + 50, 2)).await.unwrap();
    assert_eq!(
        (found.undated, found.waiting, found.pool),
        (1, 1, 0),
        "{found:?}"
    );
}

#[test]
fn the_buckets_count_what_the_memory_held_at_each_end() {
    let point = |id, added, ended| Point {
        id,
        added,
        ended,
        vector: vec![1.0, 0.0],
    };
    let pool = vec![
        point(1, 0, None),
        point(2, 10, Some(60)),
        point(3, 20, None),
        point(4, 70, None),
    ];
    let (list, centres) = buckets(&pool, 0, 100, 2);
    assert_eq!(list[0].end_ms, 50);
    assert_eq!((list[0].held, list[0].entered, list[0].left), (3, 3, 0));
    assert_eq!(list[1].end_ms, 100);
    assert_eq!((list[1].held, list[1].entered, list[1].left), (3, 1, 1));
    assert_eq!(centres.len(), 2);
    assert!(list.iter().all(|bucket| bucket.centred));
}

/// The facts of a third era: a garden of water.
const POND: [&str; 4] = [
    "the garden pond holds fish and frogs",
    "the garden pond freezes in winter over the fish",
    "the garden frogs sing by the pond at dusk",
    "the garden pond needs a pump for the fish",
];

#[tokio::test]
async fn each_jump_lists_the_facts_that_came_in_since_the_jump_before() {
    let (store, now) = in_eras(&[&SOIL, &ROBOTS, &POND]).await;
    let found = store.drift(&query(now, 3)).await.unwrap();
    assert_eq!(found.jumps.len(), 2, "{found:?}");
    let texts =
        |jump: &Jump| -> Vec<String> { jump.rows.iter().map(|hit| hit.text.clone()).collect() };
    let robots = texts(&found.jumps[0]);
    let pond = texts(&found.jumps[1]);
    assert!(
        robots
            .iter()
            .all(|text| ROBOTS.iter().any(|fact| text.starts_with(fact))),
        "{robots:?}"
    );
    assert!(
        pond.iter()
            .all(|text| POND.iter().any(|fact| text.starts_with(fact))),
        "{pond:?}"
    );
    assert!(found.jumps[0].end_ms < found.jumps[1].end_ms);
    // Two turns: the path is longer than the straight line.
    assert!(found.path.unwrap() > found.reach.unwrap(), "{found:?}");
}

#[tokio::test]
async fn a_call_past_the_bucket_cap_holds_at_the_cap() {
    let (store, now) = two_eras().await;
    let found = store.drift(&query(now, 500)).await.unwrap();
    assert_eq!(found.buckets.len(), 12, "{found:?}");
}
