//! The entity graph: a keyed fact links its entities, an episode links the
//! entities that it names, and a recall follows the links (ADR
//! `memory-is-an-entity-graph`).

use autumn_harvest_agent::episode::EpisodeStore;
use autumn_harvest_agent::memory::{EditKey, MemoryScope, MemoryStore};
use serde_json::Value;

use super::graph::{ENTITY, MENTIONS, OBJECT, SAME_AS, SUBJECT, join};
use super::tests::{add, episode, log_scope, recall, remove, scope, store};
use super::*;

/// Adds each fact of `facts` to the memory, one edit each.
async fn facts(store: &AletheiaStores, facts: &[&str]) {
    for (n, fact) in facts.iter().enumerate() {
        store
            .apply(
                &scope(),
                add(fact),
                &EditKey::new(format!("fact-{n}-{fact}")),
            )
            .await
            .unwrap();
    }
}

/// Appends the episode `id` with `text` to the log.
async fn append(store: &AletheiaStores, id: &str, text: &str) {
    store
        .append(
            &log_scope(),
            &EditKey::new(format!("episode:{id}")),
            episode(id, text),
            50,
        )
        .await
        .unwrap();
}

/// The current entity of `key` in the memory scope, or `None`.
async fn entity(store: &AletheiaStores, key: &str) -> Option<NodeView> {
    let eid = join(&[scope().as_str(), key]);
    store
        .db
        .read(move |tx| find_one(tx, ENTITY, "eid", &eid))
        .await
        .unwrap()
}

/// The keys of the current entities of the memory scope, sorted.
async fn keys(store: &AletheiaStores) -> Vec<String> {
    let scope = scope().as_str().to_owned();
    let mut keys: Vec<String> = store
        .db
        .read(move |tx| find_all(tx, ENTITY, "scope", &scope))
        .await
        .unwrap()
        .iter()
        .filter_map(|node| text(node, "key"))
        .collect();
    keys.sort();
    keys
}

/// The one current fact whose text is `text`, live or ended.
async fn fact(store: &AletheiaStores, text: &str) -> u64 {
    let text = text.to_owned();
    let found = store
        .db
        .read(move |tx| tx.find_nodes(FACT, "text", &Value::from(text)))
        .await
        .unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    found[0]
}

/// The edges `label` out of `node`: each target and its `outside` mark.
async fn out(store: &AletheiaStores, node: u64, label: &'static str) -> Vec<(u64, bool)> {
    store
        .db
        .read(move |tx| tx.outgoing(node, Some(label)))
        .await
        .unwrap()
        .into_iter()
        .map(|edge| {
            let outside = edge
                .properties
                .get("outside")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            (edge.target, outside)
        })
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

/// The current episode node of the run `id`.
async fn episode_node(store: &AletheiaStores, id: &str) -> u64 {
    let id = id.to_owned();
    let found = store
        .db
        .read(move |tx| tx.find_nodes(EPISODE, "episode_id", &Value::from(id)))
        .await
        .unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    found[0]
}

/// The facts that a recall of `query` finds, with or without the graph.
async fn found(store: &AletheiaStores, query: &str, expand: bool, limit: usize) -> Vec<Recalled> {
    let mut ask = recall(query, vec![RecallKind::Fact]);
    ask.expand = expand;
    ask.limit = limit;
    store.recall(&ask).await.unwrap()
}

fn texts(hits: &[Recalled]) -> Vec<&str> {
    hits.iter().map(|hit| hit.text.as_str()).collect()
}

#[tokio::test]
async fn a_fact_links_its_subject_and_its_objects() {
    let store = store().await;
    facts(
        &store,
        &[
            "zerg | depends on | littleguy (2026-12-01)",
            "littleguy | runs on | AletheiaDB",
        ],
    )
    .await;
    assert_eq!(keys(&store).await, vec!["aletheiadb", "littleguy", "zerg"]);
    let zerg = entity(&store, "zerg").await.unwrap();
    let littleguy = entity(&store, "littleguy").await.unwrap();
    assert_eq!(text(&zerg, "name").as_deref(), Some("zerg"));
    assert!(!flag(&zerg, "outside"));
    let first = fact(&store, "zerg | depends on | littleguy (2026-12-01)").await;
    assert_eq!(out(&store, first, SUBJECT).await, vec![(zerg.id, false)]);
    assert_eq!(
        out(&store, first, OBJECT).await,
        vec![(littleguy.id, false)]
    );
    let second = fact(&store, "littleguy | runs on | AletheiaDB").await;
    assert_eq!(
        out(&store, second, SUBJECT).await,
        vec![(littleguy.id, false)],
        "a second fact finds the entity by its key"
    );
}

#[tokio::test]
async fn a_fact_without_a_triple_links_nothing() {
    let store = store().await;
    facts(&store, &["Mark likes green tea", "it | is | 42"]).await;
    assert_eq!(keys(&store).await, Vec::<String>::new());
}

#[tokio::test]
async fn an_outside_fact_marks_its_edges_and_its_new_entities() {
    let store = store().await;
    facts(&store, &["Some Page | says | Paris [outside]"]).await;
    let paris = entity(&store, "paris").await.unwrap();
    assert!(flag(&paris, "outside"), "only an outside fact names it");
    let page = fact(&store, "Some Page | says | Paris [outside]").await;
    assert_eq!(out(&store, page, OBJECT).await, vec![(paris.id, true)]);
    facts(&store, &["Paris | is in | France"]).await;
    let paris = entity(&store, "paris").await.unwrap();
    assert!(!flag(&paris, "outside"), "a clean fact names it now");
}

#[tokio::test]
async fn an_ended_fact_keeps_its_edges() {
    let store = store().await;
    facts(&store, &["zerg | depends on | littleguy"]).await;
    store
        .apply(&scope(), remove("zerg | depends on"), &EditKey::new("end"))
        .await
        .unwrap();
    let ended = fact(&store, "zerg | depends on | littleguy").await;
    assert_eq!(out(&store, ended, SUBJECT).await.len(), 1);
}

#[tokio::test]
async fn an_episode_mentions_the_entities_that_it_names() {
    let store = store().await;
    facts(&store, &["zerg | depends on | littleguy"]).await;
    append(&store, "e1", "We moved zerg to the new host.").await;
    append(&store, "e2", "The littleguy-stores crate failed to build.").await;
    let zerg = entity(&store, "zerg").await.unwrap();
    let littleguy = entity(&store, "littleguy").await.unwrap();
    let e1 = episode_node(&store, "e1").await;
    let e2 = episode_node(&store, "e2").await;
    assert_eq!(into(&store, zerg.id, MENTIONS).await, vec![e1]);
    assert!(
        !into(&store, littleguy.id, MENTIONS).await.contains(&e2),
        "a hyphen joins littleguy to another word"
    );
}

#[tokio::test]
async fn a_fact_links_the_episodes_that_it_lists() {
    let store = store().await;
    append(&store, "e1", "The zerg deploy failed today.").await;
    facts(&store, &["zerg | failed on | Tuesday [episodes: e1]"]).await;
    let zerg = entity(&store, "zerg").await.unwrap();
    let e1 = episode_node(&store, "e1").await;
    assert_eq!(into(&store, zerg.id, MENTIONS).await, vec![e1]);
}

/// The test that the ADR names: a fact that shares no word with the query
/// comes back through an entity that a closer fact names.
#[tokio::test]
async fn a_recall_finds_through_an_entity_what_the_vectors_miss() {
    let store = store().await;
    facts(
        &store,
        &[
            "zerg | depends on | littleguy",
            "littleguy | runs on | AletheiaDB",
            "Mark | likes | green tea",
        ],
    )
    .await;
    let vectors = found(&store, "zerg", false, 5).await;
    assert_eq!(
        texts(&vectors),
        vec!["zerg | depends on | littleguy"],
        "the vectors alone miss the second fact"
    );
    assert!(vectors.iter().all(|hit| hit.via.is_none()));
    let graph = found(&store, "zerg", true, 5).await;
    assert_eq!(
        texts(&graph),
        vec![
            "zerg | depends on | littleguy",
            "littleguy | runs on | AletheiaDB"
        ],
        "the graph adds the fact of the shared entity, and no other"
    );
    let via = graph[1].via.as_ref().unwrap();
    assert_eq!(via.entity, "littleguy");
    assert_eq!(via.seed, "zerg | depends on | littleguy");
    assert!(!via.outside);
    assert!(graph[1].score > 0.0 && graph[1].score < graph[0].score);
    assert!(graph[0].via.is_none(), "a vector hit keeps its own score");
}

#[tokio::test]
async fn outside_facts_do_not_crowd_out_the_clean_facts_of_an_entity() {
    let store = store().await;
    facts(
        &store,
        &[
            "zerg | depends on | littleguy",
            "littleguy | runs on | AletheiaDB",
        ],
    )
    .await;
    let pages: Vec<String> = (0..40)
        .map(|n| format!("littleguy | links | page{n:02} [outside]"))
        .collect();
    let pages: Vec<&str> = pages.iter().map(String::as_str).collect();
    facts(&store, &pages).await;
    let graph = found(&store, "zerg", true, 5).await;
    assert!(
        texts(&graph).contains(&"littleguy | runs on | AletheiaDB"),
        "{:?}",
        texts(&graph)
    );
    let clean = graph
        .iter()
        .find(|hit| hit.text == "littleguy | runs on | AletheiaDB")
        .unwrap();
    assert!(
        graph
            .iter()
            .filter(|hit| hit.via.as_ref().is_some_and(|via| via.outside))
            .all(|hit| hit.score <= clean.score),
        "a clean fact ranks above outside text"
    );
}

#[tokio::test]
async fn ended_versions_do_not_use_the_places_of_current_facts() {
    let store = store().await;
    facts(
        &store,
        &[
            "zerg | depends on | littleguy",
            "littleguy | runs on | AletheiaDB",
        ],
    )
    .await;
    for n in 0..40 {
        let note = format!("littleguy | had note | n{n:02}");
        store
            .apply(&scope(), add(&note), &EditKey::new(format!("add-{n}")))
            .await
            .unwrap();
        store
            .apply(&scope(), remove(&note), &EditKey::new(format!("drop-{n}")))
            .await
            .unwrap();
    }
    let mut ask = recall("zerg", vec![RecallKind::Fact]);
    ask.window = Window::Now;
    ask.expand = true;
    ask.limit = 5;
    let graph = store.recall(&ask).await.unwrap();
    assert!(
        texts(&graph).contains(&"littleguy | runs on | AletheiaDB"),
        "{:?}",
        texts(&graph)
    );
}

#[tokio::test]
async fn a_recall_of_one_keeps_its_best_vector_hit() {
    let store = store().await;
    facts(
        &store,
        &[
            "zerg | depends on | littleguy",
            "littleguy | runs on | AletheiaDB",
        ],
    )
    .await;
    let graph = found(&store, "zerg", true, 1).await;
    assert_eq!(texts(&graph), vec!["zerg | depends on | littleguy"]);
    let two = found(&store, "zerg", true, 2).await;
    assert_eq!(
        texts(&two),
        vec![
            "zerg | depends on | littleguy",
            "littleguy | runs on | AletheiaDB"
        ]
    );
}

#[tokio::test]
async fn a_clean_fact_gives_an_outside_entity_its_own_spelling() {
    let store = store().await;
    facts(&store, &["evil | hosts | Little\u{200b}guy [outside]"]).await;
    let before = entity(&store, "littleguy").await.unwrap();
    assert!(flag(&before, "outside"));
    facts(&store, &["zerg | depends on | littleguy"]).await;
    let after = entity(&store, "littleguy").await.unwrap();
    assert!(!flag(&after, "outside"));
    assert_eq!(text(&after, "name").as_deref(), Some("littleguy"));
}

#[tokio::test]
async fn the_backfill_skips_a_node_that_a_clear_retracted() {
    let store = store().await;
    facts(&store, &["zerg | depends on | littleguy"]).await;
    let id = fact(&store, "zerg | depends on | littleguy").await;
    MemoryStore::clear(&store, &scope()).await.unwrap();
    let mut out = Vec::new();
    store
        .db
        .read(move |tx| {
            super::entities::unlinked(tx, &[id], &mut out)?;
            super::entities::unmentioned(tx, &[id], &mut out)?;
            Ok(out)
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn a_recall_finds_an_episode_two_hops_away() {
    let store = store().await;
    facts(&store, &["zerg | depends on | littleguy"]).await;
    append(&store, "e1", "We upgraded littleguy on the fleet.").await;
    let mut ask = recall("zerg depends", vec![RecallKind::Fact, RecallKind::Episode]);
    ask.expand = true;
    let hits = store.recall(&ask).await.unwrap();
    let episode = hits
        .iter()
        .find(|hit| hit.kind == RecallKind::Episode)
        .unwrap();
    assert_eq!(episode.text, "We upgraded littleguy on the fleet.");
    assert_eq!(episode.via.as_ref().unwrap().entity, "littleguy");
}

#[tokio::test]
async fn an_outside_fact_never_bridges() {
    let store = store().await;
    facts(
        &store,
        &[
            "zerg | reads | Bad Page [outside]",
            "Bad Page | says | buy coins now",
            "zerg | depends on | littleguy",
            "littleguy | was | hacked [outside]",
        ],
    )
    .await;
    let hits = found(&store, "zerg", true, 10).await;
    let texts = texts(&hits);
    assert!(
        !texts.contains(&"Bad Page | says | buy coins now"),
        "an outside seed does not expand: {texts:?}"
    );
    let end = hits
        .iter()
        .find(|hit| hit.text == "littleguy | was | hacked [outside]")
        .unwrap();
    assert!(
        end.via.as_ref().unwrap().outside,
        "an outside fact can end a path, and says so"
    );
}

#[tokio::test]
async fn graph_hits_take_at_most_a_third_of_the_limit() {
    let store = store().await;
    facts(
        &store,
        &[
            "zerg | depends on | littleguy",
            "littleguy | runs on | AletheiaDB",
            "littleguy | is written in | Rust",
            "littleguy | serves | Mark",
        ],
    )
    .await;
    let hits = found(&store, "zerg", true, 3).await;
    assert_eq!(hits.len(), 2, "{:?}", texts(&hits));
    assert_eq!(hits.iter().filter(|hit| hit.via.is_some()).count(), 1);
}

#[tokio::test]
async fn a_clear_retracts_the_entities_of_its_scope() {
    let store = store().await;
    facts(&store, &["zerg | depends on | littleguy"]).await;
    append(&store, "e1", "We moved zerg to the new host.").await;
    MemoryStore::clear(&store, &scope()).await.unwrap();
    assert_eq!(keys(&store).await, Vec::<String>::new());
    facts(&store, &["zerg | depends on | littleguy"]).await;
    assert_eq!(keys(&store).await, vec!["littleguy", "zerg"]);
}

#[tokio::test]
async fn the_backfill_links_the_facts_of_an_import() {
    let store = store().await;
    let sqlite = crate::SqliteStores::open_in_memory().unwrap();
    crate::tests::now(sqlite.apply(
        &scope(),
        add("zerg | depends on | littleguy"),
        &EditKey::new("k1"),
    ))
    .unwrap();
    assert!(store.import(sqlite.memory_rows().unwrap()).await.unwrap());
    assert!(keys(&store).await.is_empty(), "an import writes no entity");
    assert_eq!(store.link_entities().await.unwrap(), 1);
    assert_eq!(keys(&store).await, vec!["littleguy", "zerg"]);
    assert_eq!(
        store.link_entities().await.unwrap(),
        0,
        "a second pass is a no-op"
    );
}

#[tokio::test]
async fn the_backfill_links_the_mentions_once() {
    let store = store().await;
    let sqlite = crate::SqliteStores::open_in_memory().unwrap();
    crate::tests::now(sqlite.apply(
        &scope(),
        add("zerg | depends on | littleguy"),
        &EditKey::new("k1"),
    ))
    .unwrap();
    crate::tests::now(sqlite.append(
        &log_scope(),
        &EditKey::new("episode:e1"),
        episode("e1", "We moved zerg to the new host."),
        50,
    ))
    .unwrap();
    // A new store records the mention layout, and an import invalidates it.
    assert!(store.import(sqlite.memory_rows().unwrap()).await.unwrap());
    store.link_entities().await.unwrap();
    let zerg = entity(&store, "zerg").await.unwrap();
    let e1 = episode_node(&store, "e1").await;
    assert_eq!(into(&store, zerg.id, MENTIONS).await, vec![e1]);
    store.link_entities().await.unwrap();
    assert_eq!(into(&store, zerg.id, MENTIONS).await, vec![e1], "once");
}

#[tokio::test]
async fn the_backfill_completes_an_episode_that_a_fact_linked_in_part() {
    let store = store().await;
    let sqlite = crate::SqliteStores::open_in_memory().unwrap();
    for (n, fact) in [
        "zerg | depends on | littleguy [episodes: e1]",
        "Mark | likes | green tea",
    ]
    .iter()
    .enumerate()
    {
        crate::tests::now(sqlite.apply(&scope(), add(fact), &EditKey::new(format!("k{n}"))))
            .unwrap();
    }
    crate::tests::now(sqlite.append(
        &log_scope(),
        &EditKey::new("episode:e1"),
        episode("e1", "Mark moved zerg to the new host."),
        50,
    ))
    .unwrap();
    assert!(store.import(sqlite.memory_rows().unwrap()).await.unwrap());
    store.link_entities().await.unwrap();
    let e1 = episode_node(&store, "e1").await;
    let zerg = entity(&store, "zerg").await.unwrap();
    let mark = entity(&store, "mark").await.unwrap();
    assert_eq!(into(&store, zerg.id, MENTIONS).await, vec![e1]);
    assert_eq!(
        into(&store, mark.id, MENTIONS).await,
        vec![e1],
        "the mention pass adds what the fact pass did not"
    );
    store.link_entities().await.unwrap();
    assert_eq!(into(&store, zerg.id, MENTIONS).await, vec![e1], "once");
}

#[tokio::test]
async fn a_new_entity_links_the_recent_episodes_that_name_it() {
    let store = store().await;
    append(&store, "e1", "We moved zerg to the new host.").await;
    facts(&store, &["zerg | depends on | littleguy"]).await;
    let zerg = entity(&store, "zerg").await.unwrap();
    let e1 = episode_node(&store, "e1").await;
    assert_eq!(into(&store, zerg.id, MENTIONS).await, vec![e1]);
}

#[tokio::test]
async fn a_specific_name_wins_a_place_over_common_words() {
    let store = store().await;
    let common = [
        "alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel", "india",
        "juliet", "kilo", "lima", "mike", "november", "oscar", "papa",
    ];
    facts(
        &store,
        &[
            &format!("mark | likes | {}", common.join("; ")),
            "Lisbon | is in | portugal",
        ],
    )
    .await;
    let text = format!("mark said {} and Lisbon", common.join(" "));
    append(&store, "e1", &text).await;
    let lisbon = entity(&store, "lisbon").await.unwrap();
    let e1 = episode_node(&store, "e1").await;
    assert_eq!(into(&store, lisbon.id, MENTIONS).await, vec![e1]);
}

#[tokio::test]
async fn a_merge_joins_two_names_and_an_unmerge_undoes_it() {
    let store = store().await;
    facts(
        &store,
        &["Mark | owns | zerg", "the owner | drinks | green tea"],
    )
    .await;
    let before = found(&store, "zerg owns", true, 5).await;
    assert!(!texts(&before).contains(&"the owner | drinks | green tea"));
    store
        .merge_entities(&scope(), "Mark", "the owner")
        .await
        .unwrap();
    let mark = entity(&store, "mark").await.unwrap();
    assert_eq!(out(&store, mark.id, SAME_AS).await.len(), 1);
    let merged = found(&store, "zerg owns", true, 5).await;
    assert!(
        texts(&merged).contains(&"the owner | drinks | green tea"),
        "{:?}",
        texts(&merged)
    );
    assert_eq!(store.unmerge_entity(&scope(), "Mark").await.unwrap(), 1);
    let after = found(&store, "zerg owns", true, 5).await;
    assert!(!texts(&after).contains(&"the owner | drinks | green tea"));
}

#[tokio::test]
async fn a_merge_refuses_an_unknown_name_and_one_entity() {
    let store = store().await;
    facts(&store, &["Mark | owns | zerg"]).await;
    let unknown = store
        .merge_entities(&scope(), "Mark", "nobody here")
        .await
        .unwrap_err();
    assert!(unknown.message().contains("no entity"), "{unknown}");
    let same = store
        .merge_entities(&scope(), "Mark", "mark")
        .await
        .unwrap_err();
    assert!(same.message().contains("one entity"), "{same}");
    let other = MemoryScope::new("agent:other/mark");
    let none = store
        .merge_entities(&other, "Mark", "zerg")
        .await
        .unwrap_err();
    assert!(none.message().contains("no entity"), "{none}");
}

#[tokio::test]
async fn a_merge_group_holds_at_most_eight_entities() {
    let store = store().await;
    let names: Vec<String> = (0..10).map(|n| format!("Name{n}")).collect();
    let lines: Vec<String> = names
        .iter()
        .map(|name| format!("{name} | owns | zerg"))
        .collect();
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    facts(&store, &refs).await;
    for name in &names[1..8] {
        store
            .merge_entities(&scope(), &names[0], name)
            .await
            .unwrap();
    }
    let full = store
        .merge_entities(&scope(), &names[0], &names[8])
        .await
        .unwrap_err();
    assert!(full.message().contains('8'), "{full}");
}

#[tokio::test]
async fn the_health_counts_entities_and_relations() {
    let store = store().await;
    facts(
        &store,
        &[
            "zerg | depends on | littleguy",
            "littleguy | runs on | AletheiaDB",
            "Mark likes green tea",
        ],
    )
    .await;
    let health = store.health().await.unwrap();
    assert_eq!(health.entities, 3);
    assert_eq!(health.relations, 2);
    assert!(health.labels.iter().any(|label| label.label == ENTITY));
    let sample = health.sample(1);
    assert_eq!((sample.entities, sample.relations), (3, 2));
}

#[cfg(feature = "semantic-reasoning")]
mod paths {
    use super::*;
    use crate::aletheia::{Connect, Found};

    fn connect(topics: &[&str]) -> Connect {
        let mut scopes = recall("", Vec::new());
        scopes.window = Window::Now;
        Connect {
            scopes,
            topics: topics.iter().map(|t| (*t).to_owned()).collect(),
            limit: 3,
        }
    }

    #[tokio::test]
    async fn connect_finds_a_path_of_facts() {
        let store = store().await;
        facts(
            &store,
            &[
                "zerg | depends on | littleguy",
                "littleguy | runs on | AletheiaDB",
                "Mark | likes | green tea",
            ],
        )
        .await;
        let found = store
            .connect(&connect(&["zerg", "AletheiaDB"]))
            .await
            .unwrap();
        assert_eq!(found.paths.len(), 1);
        let Found::Path(steps) = &found.paths[0].found else {
            panic!("{:?}", found.paths);
        };
        let shown: Vec<String> = steps.iter().map(ToString::to_string).collect();
        assert_eq!(
            shown,
            vec![
                "zerg -depends on-> littleguy",
                "littleguy -runs on-> AletheiaDB"
            ]
        );
        let back = store
            .connect(&connect(&["AletheiaDB", "zerg"]))
            .await
            .unwrap();
        let Found::Path(steps) = &back.paths[0].found else {
            panic!("{:?}", back.paths);
        };
        assert_eq!(steps[0].to_string(), "AletheiaDB <-runs on- littleguy");
    }

    #[tokio::test]
    async fn a_shorter_path_through_merged_names_wins() {
        let store = store().await;
        facts(
            &store,
            &[
                "Sun | feeds | Alpha",
                "Alpha | feeds | Xray",
                "Xray | feeds | Yoke",
                "Yoke | feeds | Vale",
                "Vale | feeds | Goal",
                "Sun | warms | Beta",
                "Coda | holds | Quill",
                "Delta | reaches | Vale",
            ],
        )
        .await;
        store
            .merge_entities(&scope(), "Beta", "Coda")
            .await
            .unwrap();
        store
            .merge_entities(&scope(), "Coda", "Delta")
            .await
            .unwrap();
        let found = store.connect(&connect(&["Sun", "Goal"])).await.unwrap();
        let Found::Path(steps) = &found.paths[0].found else {
            panic!("{:?}", found.paths);
        };
        let shown: Vec<String> = steps.iter().map(ToString::to_string).collect();
        assert_eq!(
            shown,
            vec![
                "Sun -warms-> Beta",
                "Beta -same as-> Coda",
                "Coda -same as-> Delta",
                "Delta -reaches-> Vale",
                "Vale -feeds-> Goal",
            ],
            "a merge costs no fact"
        );
    }

    #[tokio::test]
    async fn two_names_of_one_entity_are_the_same_entity_not_a_path() {
        let store = store().await;
        facts(
            &store,
            &["Mark | owns | zerg", "the owner | drinks | green tea"],
        )
        .await;
        store
            .merge_entities(&scope(), "Mark", "the owner")
            .await
            .unwrap();
        let found = store
            .connect(&connect(&["Mark", "the owner"]))
            .await
            .unwrap();
        assert_eq!(
            found.paths[0].found,
            Found::SameEntity(String::from("Mark"))
        );
    }

    #[tokio::test]
    async fn connect_says_when_no_path_or_no_entity_is_there() {
        let store = store().await;
        facts(
            &store,
            &["zerg | depends on | littleguy", "Mark | likes | green tea"],
        )
        .await;
        let found = store
            .connect(&connect(&["zerg", "green tea", "qwxyz"]))
            .await
            .unwrap();
        let outcomes: Vec<&Found> = found.paths.iter().map(|pair| &pair.found).collect();
        assert_eq!(
            outcomes,
            vec![&Found::NoPath, &Found::NoEntity, &Found::NoEntity]
        );
    }

    #[tokio::test]
    async fn an_ended_or_outside_fact_is_no_step() {
        let store = store().await;
        facts(
            &store,
            &[
                "zerg | depends on | littleguy",
                "littleguy | links | Evil Site [outside]",
                "Evil Site | hosts | AletheiaDB [outside]",
            ],
        )
        .await;
        let found = store
            .connect(&connect(&["zerg", "AletheiaDB"]))
            .await
            .unwrap();
        assert_eq!(found.paths[0].found, Found::NoPath);
        store
            .apply(&scope(), remove("zerg | depends on"), &EditKey::new("end"))
            .await
            .unwrap();
        let found = store
            .connect(&connect(&["zerg", "littleguy"]))
            .await
            .unwrap();
        assert_eq!(found.paths[0].found, Found::NoPath);
    }
}

/// A clear can retract an entity between the read of the mentions and the
/// write of their edges. The write skips that entity and does not fail.
#[tokio::test]
async fn the_mention_pass_skips_an_entity_that_a_clear_retracted() {
    let store = store().await;
    facts(&store, &["zerg | depends on | littleguy"]).await;
    append(&store, "e1", "We upgraded littleguy on the fleet.").await;
    let episode = episode_node(&store, "e1").await;
    // The pass reads the matches with no lock.
    let (found, _) = store
        .db
        .read(move |tx| {
            super::entities::mentions_of(tx, &[episode], super::entities::ByScope::new())
        })
        .await
        .unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    // A clear of the memory runs before the pass takes the write lock.
    MemoryStore::clear(&store, &scope()).await.unwrap();
    assert!(entity(&store, "littleguy").await.is_none());
    store
        .db
        .write(move |tx| super::entities::link_found(tx, found))
        .await
        .unwrap();
    assert_eq!(out(&store, episode, MENTIONS).await, Vec::new());
}

/// A hit of the recall with `text`, `score` and the graph seed `seed`.
fn hit(text: &str, score: f32, seed: Option<&str>) -> (u64, Recalled) {
    let via = seed.map(|seed| Via {
        entity: String::from("littleguy"),
        seed: seed.to_owned(),
        outside: false,
    });
    let recalled = Recalled {
        kind: RecallKind::Fact,
        text: text.to_owned(),
        block: None,
        name: None,
        score,
        at_ms: 0,
        current: true,
        undated: false,
        grounding: None,
        via,
    };
    (0, recalled)
}

/// The texts of `hits` with the seed of each graph hit.
fn placed(hits: &[(u64, Recalled)]) -> Vec<(String, Option<String>)> {
    hits.iter()
        .map(|(_, hit)| {
            (
                hit.text.clone(),
                hit.via.as_ref().map(|via| via.seed.clone()),
            )
        })
        .collect()
}

/// A hit of the graph cites its seed, so the seed stays in the reply. The
/// recall floor drops a graph hit whose seed is not there.
#[test]
fn a_graph_hit_never_pushes_out_its_own_seed() {
    let shown = || {
        vec![
            hit("A", 0.9, None),
            hit("B", 0.8, None),
            hit("C", 0.7, None),
        ]
    };
    // The only graph hit comes from the last seed: the seed keeps its place.
    let alone = super::entities::place(shown(), vec![hit("D", 0.5, Some("C"))], 3);
    assert_eq!(
        placed(&alone),
        vec![
            (String::from("A"), None),
            (String::from("B"), None),
            (String::from("C"), None)
        ]
    );
    // A weaker graph hit whose seed stays takes the place.
    let graph = vec![hit("D", 0.5, Some("C")), hit("E", 0.4, Some("A"))];
    let mixed = super::entities::place(shown(), graph, 3);
    assert_eq!(
        placed(&mixed),
        vec![
            (String::from("A"), None),
            (String::from("B"), None),
            (String::from("E"), Some(String::from("A")))
        ]
    );
}

proptest::proptest! {
    /// For any hits, the reply keeps the best vector hit and the seed of each
    /// graph hit, and the graph takes at most a third of the places.
    #[test]
    fn the_places_keep_each_seed(
        vectors in 0_u8..10,
        seeds in proptest::collection::vec(0_u8..12, 0..10),
        limit in 0_usize..12,
    ) {
        let shown: Vec<(u64, Recalled)> = (0..vectors)
            .map(|n| hit(&format!("v{n}"), 1.0 / (1.0 + f32::from(n)), None))
            .collect();
        let graph: Vec<(u64, Recalled)> = seeds
            .iter()
            .zip(0_u8..)
            .map(|(seed, n)| hit(&format!("g{n}"), 0.4 / (1.0 + f32::from(n)), Some(&format!("v{seed}"))))
            .collect();
        let placed = super::entities::place(shown, graph, limit);
        proptest::prop_assert!(placed.len() <= limit);
        let texts: Vec<&str> = placed
            .iter()
            .filter(|(_, hit)| hit.via.is_none())
            .map(|(_, hit)| hit.text.as_str())
            .collect();
        if vectors > 0 && limit > 0 {
            proptest::prop_assert!(texts.contains(&"v0"));
        }
        let graph_hits = placed.iter().filter(|(_, hit)| hit.via.is_some()).count();
        proptest::prop_assert!(graph_hits <= limit.div_ceil(3));
        for (_, hit) in &placed {
            if let Some(via) = &hit.via {
                proptest::prop_assert!(texts.contains(&via.seed.as_str()));
            }
        }
    }
}
