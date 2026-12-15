//! The edges that the store writes: `REPLACES`, `FROM` and `NEXT`.

use autumn_harvest_agent::episode::EpisodeStore;
use autumn_harvest_agent::memory::{EditKey, MemoryScope, MemoryStore};
use proptest::prelude::*;
use serde_json::Value;

use super::graph::{EPISODE, NOTE};
use super::tests::{add, embedder, episode, log_scope, scope, store};
use super::*;

fn replace(old: &str, text: &str) -> MemoryOp {
    MemoryOp::Replace {
        block: String::from("memory"),
        old: String::from(old),
        text: String::from(text),
    }
}

/// The current nodes of `label` whose `property` is `value`, oldest first.
async fn ids(store: &AletheiaStores, label: &'static str, property: &str, value: &str) -> Vec<u64> {
    let property = property.to_owned();
    let value = value.to_owned();
    store
        .db
        .read(move |tx| tx.find_nodes(label, &property, &Value::from(value)))
        .await
        .unwrap()
}

/// The one current node of `label` whose `property` is `value`.
async fn id(store: &AletheiaStores, label: &'static str, property: &str, value: &str) -> u64 {
    let found = ids(store, label, property, value).await;
    assert_eq!(found.len(), 1, "{label} {property}={value}: {found:?}");
    found[0]
}

/// The targets of the edges `label` out of `node`.
async fn out(store: &AletheiaStores, node: u64, label: &'static str) -> Vec<u64> {
    store
        .db
        .read(move |tx| tx.outgoing(node, Some(label)))
        .await
        .unwrap()
        .into_iter()
        .map(|edge| edge.target)
        .collect()
}

/// The sources of the edges `label` into `node`.
async fn into(store: &AletheiaStores, node: u64, label: &'static str) -> Vec<u64> {
    store
        .db
        .read(move |tx| tx.incoming(node, Some(label)))
        .await
        .unwrap()
        .into_iter()
        .map(|edge| edge.source)
        .collect()
}

async fn edges(store: &AletheiaStores) -> u64 {
    store.health().await.unwrap().edges
}

async fn append(store: &AletheiaStores, scope: &MemoryScope, id: &str, max: u32) {
    store
        .append(
            scope,
            &EditKey::new(format!("episode:{id}")),
            episode(id, &format!("the answer of {id}")),
            max,
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn a_replace_links_the_new_fact_to_the_old_one() {
    let store = store().await;
    store
        .apply(&scope(), add("Mark likes tea"), &EditKey::new("k1"))
        .await
        .unwrap();
    store
        .apply(
            &scope(),
            replace("tea", "Mark likes green tea"),
            &EditKey::new("k2"),
        )
        .await
        .unwrap();
    let old = id(&store, FACT, "text", "Mark likes tea").await;
    let new = id(&store, FACT, "text", "Mark likes green tea").await;
    assert_eq!(out(&store, new, REPLACES).await, vec![old]);
    assert_eq!(into(&store, old, REPLACES).await, vec![new]);
    // The property stays, for the readers that use it.
    let node = store.db.read(move |tx| tx.get_node(new)).await.unwrap();
    assert_eq!(node.properties["replaces"], Value::from(old));
    // An add and a remove replace nothing.
    store
        .apply(&scope(), add("Mark walks"), &EditKey::new("k3"))
        .await
        .unwrap();
    let walks = id(&store, FACT, "text", "Mark walks").await;
    assert_eq!(out(&store, walks, REPLACES).await, Vec::<u64>::new());
    assert_eq!(edges(&store).await, 1);
}

#[tokio::test]
async fn a_fact_of_a_tool_call_links_to_the_episode_of_its_run() {
    let store = store().await;
    // The engine builds the key, so a change of its format fails here.
    let call = autumn_harvest_agent::ToolContext {
        run_id: autumn_harvest_agent::message::RunId::new("inc:s1"),
        call_id: String::from("call_a"),
        session_id: None,
        step: 0,
        workspace: None,
    };
    // The fact comes first: the episode is written at the end of the op.
    store
        .apply(&scope(), add("Mark likes tea"), &EditKey::for_call(&call))
        .await
        .unwrap();
    store
        .apply(&scope(), add("Mark likes cake"), &EditKey::new("k1"))
        .await
        .unwrap();
    append(&store, &log_scope(), "inc:s1", 10).await;
    let tea = id(&store, FACT, "text", "Mark likes tea").await;
    let cake = id(&store, FACT, "text", "Mark likes cake").await;
    let run = id(&store, EPISODE, "episode_id", "inc:s1").await;
    assert_eq!(out(&store, tea, FROM).await, vec![run]);
    assert_eq!(out(&store, cake, FROM).await, Vec::<u64>::new());
    assert_eq!(into(&store, run, FROM).await, vec![tea]);
    // A fact that a run writes after its episode links at once.
    store
        .apply(
            &scope(),
            add("Mark likes jam"),
            &EditKey::new("inc:s1:4:call_b"),
        )
        .await
        .unwrap();
    let jam = id(&store, FACT, "text", "Mark likes jam").await;
    assert_eq!(out(&store, jam, FROM).await, vec![run]);
    // The fact keeps its key and its run.
    let node = store.db.read(move |tx| tx.get_node(jam)).await.unwrap();
    assert_eq!(node.properties["key"], Value::from("inc:s1:4:call_b"));
    assert_eq!(node.properties["run"], Value::from("inc:s1"));
}

#[tokio::test]
async fn the_episodes_of_a_scope_chain_with_next_in_time_order() {
    let store = store().await;
    let other = MemoryScope::new("agent:helper/mark:episodes");
    // The log keeps two episodes. An evicted episode stays in the chain.
    for id in ["e1", "e2", "e3"] {
        append(&store, &log_scope(), id, 2).await;
    }
    append(&store, &other, "o1", 2).await;
    let e1 = id(&store, EPISODE, "episode_id", "e1").await;
    let e2 = id(&store, EPISODE, "episode_id", "e2").await;
    let e3 = id(&store, EPISODE, "episode_id", "e3").await;
    let o1 = id(&store, EPISODE, "episode_id", "o1").await;
    assert_eq!(out(&store, e1, NEXT).await, vec![e2]);
    assert_eq!(out(&store, e2, NEXT).await, vec![e3]);
    assert_eq!(out(&store, e3, NEXT).await, Vec::<u64>::new());
    assert_eq!(into(&store, e1, NEXT).await, Vec::<u64>::new());
    // Another scope starts its own chain.
    assert_eq!(into(&store, o1, NEXT).await, Vec::<u64>::new());
    // A retried append writes no second edge.
    append(&store, &log_scope(), "e3", 2).await;
    assert_eq!(edges(&store).await, 2);
}

#[tokio::test]
async fn an_episode_clear_ends_the_edges_of_its_episodes() {
    let store = store().await;
    store
        .apply(&scope(), add("Mark likes tea"), &EditKey::new("e1:0:c"))
        .await
        .unwrap();
    append(&store, &log_scope(), "e1", 10).await;
    append(&store, &log_scope(), "e2", 10).await;
    assert_eq!(edges(&store).await, 2, "one FROM and one NEXT");
    EpisodeStore::clear(&store, &log_scope(), &EditKey::new("c1"))
        .await
        .unwrap();
    assert_eq!(edges(&store).await, 0);
    let tea = id(&store, FACT, "text", "Mark likes tea").await;
    assert_eq!(out(&store, tea, FROM).await, Vec::<u64>::new());
    // The first episode after the clear links to no cleared one.
    append(&store, &log_scope(), "e3", 10).await;
    let e3 = id(&store, EPISODE, "episode_id", "e3").await;
    assert_eq!(into(&store, e3, NEXT).await, Vec::<u64>::new());
    assert_eq!(edges(&store).await, 0);
}

#[tokio::test]
async fn a_memory_clear_ends_the_edges_of_its_facts() {
    let store = store().await;
    store
        .apply(&scope(), add("Mark likes tea"), &EditKey::new("r1:0:c"))
        .await
        .unwrap();
    store
        .apply(
            &scope(),
            replace("tea", "Mark likes cake"),
            &EditKey::new("r1:1:c"),
        )
        .await
        .unwrap();
    append(&store, &log_scope(), "r1", 10).await;
    assert_eq!(edges(&store).await, 3, "one REPLACES and two FROM");
    MemoryStore::clear(&store, &scope()).await.unwrap();
    assert_eq!(edges(&store).await, 0);
    // A later run links only its own facts.
    store
        .apply(&scope(), add("Mark likes jam"), &EditKey::new("r2:0:c"))
        .await
        .unwrap();
    append(&store, &log_scope(), "r2", 10).await;
    assert_eq!(edges(&store).await, 2, "one FROM and one NEXT");
}

#[tokio::test]
async fn a_new_version_of_a_mirrored_note_replaces_the_old_one() {
    let store = store().await;
    let notes = MemoryScope::new("agent:assistant/mark:notes");
    for text in ["Dr Silva on Fridays", "Dr Costa on Mondays"] {
        store
            .put_notes(
                &notes,
                vec![NoteChange {
                    name: String::from("dentist"),
                    text: Some(String::from(text)),
                }],
            )
            .await
            .unwrap();
    }
    let old = id(&store, NOTE, "text", "Dr Silva on Fridays").await;
    let new = id(&store, NOTE, "text", "Dr Costa on Mondays").await;
    assert_eq!(out(&store, new, REPLACES).await, vec![old]);
    // A delete writes no new version, so no edge.
    store
        .put_notes(
            &notes,
            vec![NoteChange {
                name: String::from("dentist"),
                text: None,
            }],
        )
        .await
        .unwrap();
    assert_eq!(edges(&store).await, 1);
}

#[tokio::test]
async fn the_health_counts_the_edges_and_a_node_lists_them() {
    let store = store().await;
    store
        .apply(&scope(), add("Mark likes tea"), &EditKey::new("k1"))
        .await
        .unwrap();
    store
        .apply(
            &scope(),
            replace("tea", "Mark likes cake"),
            &EditKey::new("k2"),
        )
        .await
        .unwrap();
    append(&store, &log_scope(), "e1", 10).await;
    append(&store, &log_scope(), "e2", 10).await;
    assert_eq!(edges(&store).await, 2);
    let old = id(&store, FACT, "text", "Mark likes tea").await;
    let new = id(&store, FACT, "text", "Mark likes cake").await;
    let detail = store.node_detail(new).await.unwrap().unwrap();
    assert_eq!(detail.outgoing.len(), 1);
    assert_eq!(detail.outgoing[0].label, REPLACES);
    assert_eq!(detail.outgoing[0].target, old);
    let e2 = id(&store, EPISODE, "episode_id", "e2").await;
    let detail = store.node_detail(e2).await.unwrap().unwrap();
    assert_eq!(detail.incoming.len(), 1);
    assert_eq!(detail.incoming[0].label, NEXT);
}

#[tokio::test]
async fn an_imported_log_chains_its_episodes() {
    use crate::tests::now as ready;
    let sqlite = crate::SqliteStores::open_in_memory().unwrap();
    for id in ["e1", "e2"] {
        ready(sqlite.append(
            &log_scope(),
            &EditKey::new(format!("episode:{id}")),
            episode(id, "talk"),
            10,
        ))
        .unwrap();
    }
    let store = store().await;
    assert!(store.import(sqlite.memory_rows().unwrap()).await.unwrap());
    let e1 = id(&store, EPISODE, "episode_id", "e1").await;
    let e2 = id(&store, EPISODE, "episode_id", "e2").await;
    assert_eq!(out(&store, e1, NEXT).await, vec![e2]);
}

/// Ends every edge, and takes the edge version off the `Meta` node and the
/// last episode off each log, as in a directory from before the edges.
async fn forget_edges(store: &AletheiaStores) {
    store
        .db
        .write(|tx| {
            let at = now()?;
            for log in tx.find_nodes(LOG, "kind", &Value::from(LOG))? {
                tx.update_node(log, &patch(vec![("last", Value::Null)]))?;
            }
            for label in [FACT, EPISODE, NOTE] {
                for node in tx.find_nodes(label, "kind", &Value::from(label))? {
                    for edge in tx.outgoing(node, None)? {
                        tx.retract_edge(edge.id, at)?;
                    }
                }
            }
            let meta = tx.find_nodes(META, "kind", &Value::from(META))?;
            tx.update_node(meta[0], &patch(vec![(EDGES, Value::Null)]))
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn a_reopen_links_the_nodes_of_an_old_directory_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DIRECTORY);
    let notes = MemoryScope::new("agent:assistant/mark:notes");
    {
        let store = AletheiaStores::open(&path, embedder(), 0).await.unwrap();
        store
            .apply(&scope(), add("Mark likes tea"), &EditKey::new("r1:0:c"))
            .await
            .unwrap();
        store
            .apply(
                &scope(),
                replace("tea", "Mark likes cake"),
                &EditKey::new("r1:1:c"),
            )
            .await
            .unwrap();
        for id in ["r1", "e2", "e3"] {
            append(&store, &log_scope(), id, 2).await;
        }
        for text in ["one", "two"] {
            store
                .put_notes(
                    &notes,
                    vec![NoteChange {
                        name: String::from("n"),
                        text: Some(String::from(text)),
                    }],
                )
                .await
                .unwrap();
        }
        // Two FROM, one fact REPLACES, one note REPLACES, two NEXT.
        assert_eq!(edges(&store).await, 6);
        forget_edges(&store).await;
        assert_eq!(edges(&store).await, 0);
    }
    let store = AletheiaStores::open(&path, embedder(), 0).await.unwrap();
    // The links that the nodes record come back. A fact keeps its run, so
    // its FROM comes back too.
    assert_eq!(edges(&store).await, 6);
    let old = id(&store, FACT, "text", "Mark likes tea").await;
    let new = id(&store, FACT, "text", "Mark likes cake").await;
    assert_eq!(out(&store, new, REPLACES).await, vec![old]);
    let r1 = id(&store, EPISODE, "episode_id", "r1").await;
    let e2 = id(&store, EPISODE, "episode_id", "e2").await;
    let e3 = id(&store, EPISODE, "episode_id", "e3").await;
    assert_eq!(out(&store, r1, NEXT).await, vec![e2]);
    assert_eq!(out(&store, e2, NEXT).await, vec![e3]);
    let one = id(&store, NOTE, "text", "one").await;
    let two = id(&store, NOTE, "text", "two").await;
    assert_eq!(out(&store, two, REPLACES).await, vec![one]);
    assert_eq!(out(&store, new, FROM).await, vec![r1]);
    // A store that holds each edge writes none again.
    assert_eq!(store.link_existing().await.unwrap(), 0);
    drop(store);
    // The backfill runs once.
    let store = AletheiaStores::open(&path, embedder(), 0).await.unwrap();
    assert_eq!(edges(&store).await, 6);
    // A log from before finds its last episode, so the chain goes on.
    append(&store, &log_scope(), "e4", 2).await;
    let e4 = id(&store, EPISODE, "episode_id", "e4").await;
    assert_eq!(out(&store, e3, NEXT).await, vec![e4]);
}

#[tokio::test]
async fn a_fact_from_before_the_edges_gets_no_from() {
    let store = store().await;
    store
        .apply(&scope(), add("Mark likes tea"), &EditKey::new("r1:0:c"))
        .await
        .unwrap();
    append(&store, &log_scope(), "r1", 10).await;
    forget_edges(&store).await;
    // A fact from before keeps no run.
    let tea = id(&store, FACT, "text", "Mark likes tea").await;
    store
        .db
        .write(move |tx| tx.update_node(tea, &patch(vec![("run", Value::Null)])))
        .await
        .unwrap();
    assert_eq!(store.link_existing().await.unwrap(), 0);
    assert_eq!(out(&store, tea, FROM).await, Vec::<u64>::new());
}

#[tokio::test]
async fn a_clear_that_stops_after_its_edges_end_is_linked_again_at_the_next_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DIRECTORY);
    {
        let store = AletheiaStores::open(&path, embedder(), 0).await.unwrap();
        store
            .apply(&scope(), add("Mark likes tea"), &EditKey::new("e1:0:c"))
            .await
            .unwrap();
        append(&store, &log_scope(), "e1", 10).await;
        append(&store, &log_scope(), "e2", 10).await;
        assert_eq!(edges(&store).await, 2);
        // The first step of a clear runs, and the clear stops there.
        assert_eq!(
            store
                .end_edges(EPISODE, log_scope().as_str())
                .await
                .unwrap(),
            edges::EDGES_VERSION
        );
        assert_eq!(edges(&store).await, 0);
        assert!(store.needs_links().await.unwrap());
    }
    let store = AletheiaStores::open(&path, embedder(), 0).await.unwrap();
    assert_eq!(edges(&store).await, 2);
    assert!(!store.needs_links().await.unwrap());
    // A clear that ends well puts the layout back.
    EpisodeStore::clear(&store, &log_scope(), &EditKey::new("c1"))
        .await
        .unwrap();
    MemoryStore::clear(&store, &scope()).await.unwrap();
    assert!(!store.needs_links().await.unwrap());
    assert_eq!(edges(&store).await, 0);
}

#[tokio::test]
async fn a_log_that_names_a_retracted_episode_still_appends() {
    let store = store().await;
    append(&store, &log_scope(), "e1", 10).await;
    append(&store, &log_scope(), "e2", 10).await;
    let e1 = id(&store, EPISODE, "episode_id", "e1").await;
    let e2 = id(&store, EPISODE, "episode_id", "e2").await;
    EpisodeStore::clear(&store, &log_scope(), &EditKey::new("c1"))
        .await
        .unwrap();
    // An older build keeps `last` through a clear, on a retracted episode.
    store
        .db
        .write(move |tx| {
            let log = tx.find_nodes(LOG, "kind", &Value::from(LOG))?;
            tx.update_node(log[0], &patch(vec![("last", Value::from(e2))]))
        })
        .await
        .unwrap();
    append(&store, &log_scope(), "e3", 10).await;
    let e3 = id(&store, EPISODE, "episode_id", "e3").await;
    assert_eq!(into(&store, e3, NEXT).await, Vec::<u64>::new());
    assert!(store.node_detail(e1).await.unwrap().is_none());
}

#[tokio::test]
async fn each_mirrored_kind_links_its_versions() {
    let store = store().await;
    let plans = MemoryScope::new("agent:assistant/mark:plans");
    for kind in [
        Mirrored::Note,
        Mirrored::Idea,
        Mirrored::Goal,
        Mirrored::Skill,
        Mirrored::Script,
    ] {
        for text in ["first", "second"] {
            let change = NoteChange {
                name: String::from("7"),
                text: Some(format!("{text} {kind:?}")),
            };
            store.put_docs(kind, &plans, vec![change]).await.unwrap();
        }
        let label = kind.label();
        let old = id(&store, label, "text", &format!("first {kind:?}")).await;
        let new = id(&store, label, "text", &format!("second {kind:?}")).await;
        assert_eq!(out(&store, new, REPLACES).await, vec![old], "{kind:?}");
    }
    assert_eq!(edges(&store).await, 5);
}

#[tokio::test]
async fn the_backfill_skips_a_link_to_a_cleared_node() {
    let store = store().await;
    store
        .apply(&scope(), add("Mark likes tea"), &EditKey::new("k1"))
        .await
        .unwrap();
    store
        .apply(
            &scope(),
            replace("tea", "Mark likes cake"),
            &EditKey::new("k2"),
        )
        .await
        .unwrap();
    forget_edges(&store).await;
    // The old fact goes, and the new one keeps its `replaces` property.
    let old = id(&store, FACT, "text", "Mark likes tea").await;
    store
        .db
        .write(move |tx| tx.retract_node(old, now()?))
        .await
        .unwrap();
    assert_eq!(store.link_existing().await.unwrap(), 0);
    assert_eq!(edges(&store).await, 0);
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]

    /// Each scope holds one chain: each episode has at most one `NEXT` in
    /// and one out, and the chain follows the order of the first appends.
    #[test]
    fn each_scope_keeps_one_chain_of_next(
        appends in prop::collection::vec((0_usize..2, 0_usize..6), 1..12),
        max in 1_u32..4,
    ) {
        runtime().block_on(async {
            let store = store().await;
            let scopes = [log_scope(), MemoryScope::new("agent:helper/mark:episodes")];
            let mut seen = [BTreeSet::new(), BTreeSet::new()];
            let mut order: [Vec<String>; 2] = [Vec::new(), Vec::new()];
            for (s, n) in &appends {
                let id = format!("s{s}e{n}");
                append(&store, &scopes[*s], &id, max).await;
                if seen[*s].insert(id.clone()) {
                    order[*s].push(id);
                }
            }
            let mut want = 0;
            for (s, ids_of) in seen.iter().enumerate() {
                if ids_of.is_empty() {
                    continue;
                }
                want += ids_of.len() - 1;
                let mut heads = 0;
                for episode_id in ids_of {
                    let node = id(&store, EPISODE, "episode_id", episode_id).await;
                    let next = out(&store, node, NEXT).await;
                    let before = into(&store, node, NEXT).await;
                    prop_assert!(next.len() <= 1, "{s}: {episode_id} {next:?}");
                    prop_assert!(before.len() <= 1, "{s}: {episode_id} {before:?}");
                    if before.is_empty() {
                        heads += 1;
                    }
                }
                prop_assert_eq!(heads, 1);
                // Walk the chain from its head.
                let mut node = id(&store, EPISODE, "episode_id", &order[s][0]).await;
                for episode_id in &order[s][1..] {
                    let next = id(&store, EPISODE, "episode_id", episode_id).await;
                    prop_assert_eq!(out(&store, node, NEXT).await, vec![next]);
                    node = next;
                }
            }
            prop_assert_eq!(edges(&store).await, want as u64);
            Ok(())
        })?;
    }
}

/// The current `Meta` node.
async fn meta(store: &AletheiaStores) -> NodeView {
    store
        .db
        .read(|tx| find_one(tx, META, "kind", META))
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn a_clear_with_no_edge_to_end_writes_no_version() {
    let store = store().await;
    let before = store.health().await.unwrap().versions.node_versions;
    MemoryStore::clear(&store, &scope()).await.unwrap();
    assert_eq!(store.health().await.unwrap().versions.node_versions, before);
}

#[tokio::test]
async fn a_clear_that_ends_edges_moves_the_meta_node_to_a_new_node() {
    // A node that changes at each clear would fill the version cap of one
    // node. So each change of the `Meta` node writes a new node.
    let store = store().await;
    store.set_moved_digest("abc").await.unwrap();
    store
        .apply(&scope(), add("Mark likes tea"), &EditKey::new("r1:0:c"))
        .await
        .unwrap();
    store
        .apply(
            &scope(),
            replace("tea", "Mark likes cake"),
            &EditKey::new("r1:1:c"),
        )
        .await
        .unwrap();
    let old = meta(&store).await;
    MemoryStore::clear(&store, &scope()).await.unwrap();
    let new = meta(&store).await;
    assert_ne!(new.id, old.id);
    let id = old.id;
    assert!(
        store
            .db
            .read(move |tx| Ok(tx.get_node(id).is_err()))
            .await
            .unwrap()
    );
    // The new node keeps each property, and the layout of this build.
    let keys = [
        "embedder",
        "dimensions",
        "imported",
        "embedded_ms",
        "moved_digest",
        EDGES,
    ];
    for key in keys {
        assert_eq!(new.properties.get(key), old.properties.get(key), "{key}");
    }
    assert!(!store.needs_links().await.unwrap());
}
