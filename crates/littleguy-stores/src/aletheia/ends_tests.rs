//! The `ENDS` edge of the conflict check.

use autumn_harvest_agent::memory::{EditKey, MemoryOp, MemoryStore};

use super::graph::{ENDS, Reads, text};
use super::tests::{add, scope, store};

#[tokio::test]
async fn an_end_links_the_new_fact_to_the_ended_node() {
    let store = store().await;
    let gym = "mark | goes to the gym in | Paris";
    let rome = "mark | lives in | Rome";
    store
        .apply(&scope(), add(gym), &EditKey::new("k1"))
        .await
        .unwrap();
    store
        .apply(&scope(), add(rome), &EditKey::new("k2"))
        .await
        .unwrap();
    let old = store
        .live_fact(&scope(), "memory", gym)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        store
            .live_fact(&scope(), "memory", "no such")
            .await
            .unwrap(),
        None
    );
    let remove = MemoryOp::Remove {
        block: String::from("memory"),
        old: String::from(gym),
    };
    store
        .apply(&scope(), remove, &EditKey::new("k3"))
        .await
        .unwrap();
    assert_eq!(
        store.live_fact(&scope(), "memory", gym).await.unwrap(),
        None
    );
    assert!(store.link_end(old, &scope(), "memory", rome).await.unwrap());
    assert!(
        !store
            .link_end(old, &scope(), "memory", "gone")
            .await
            .unwrap()
    );
    let (sources, ended_by) = store
        .db
        .read(move |tx| {
            let sources: Vec<u64> = tx
                .incoming(old, Some(ENDS))?
                .into_iter()
                .map(|edge| edge.source)
                .collect();
            let node = tx.node(old)?;
            Ok((sources, text(&node, "ended_by")))
        })
        .await
        .unwrap();
    assert_eq!(sources.len(), 1);
    assert_eq!(ended_by.as_deref(), Some(rome));
}
