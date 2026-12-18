//! The `unlinked` view: memories close in meaning that no entity or run
//! ties together, through Wormhole on an indexed copy.

use autumn_harvest_agent::episode::EpisodeStore;
use autumn_harvest_agent::memory::{EditKey, MemoryScope, MemoryStore};

use super::super::super::tests::{add, episode, log_scope, recall, replace, scope, store};
use super::*;

async fn facts(store: &AletheiaStores, scope: &MemoryScope, list: &[&str]) {
    for fact in list {
        store
            .apply(scope, add(fact), &EditKey::new(format!("add:{fact}")))
            .await
            .unwrap();
    }
}

fn query(threshold: f32) -> Unlinked {
    Unlinked {
        scopes: recall("", Vec::new()),
        threshold,
        pool: 200,
        limit: 10,
    }
}

fn texts(gaps: &Gaps) -> Vec<(String, String)> {
    gaps.pairs
        .iter()
        .map(|gap| (gap.newer.text.clone(), gap.older.text.clone()))
        .collect()
}

const ALICE: &str = "alice | grows | red tomatoes in the warm greenhouse";
const BOB: &str = "bob | grows | ripe tomatoes in the warm greenhouse";

#[tokio::test]
async fn two_close_memories_that_share_no_entity_are_a_gap() {
    let store = store().await;
    facts(
        &store,
        &scope(),
        &[ALICE, BOB, "carol | fixes | old bicycles"],
    )
    .await;
    let found = store.unlinked(&query(0.5)).await.unwrap();
    assert_eq!((found.pool, found.untied), (3, 0), "{found:?}");
    let pairs = texts(&found);
    assert_eq!(pairs.len(), 1, "{found:?}");
    assert!(
        pairs[0].0.starts_with("bob") && pairs[0].1.starts_with("alice"),
        "{pairs:?}"
    );
    assert!(found.pairs[0].similarity >= 0.5);
    assert!(
        found
            .pairs
            .iter()
            .all(|gap| gap.newer.current && gap.older.current)
    );
}

#[tokio::test]
async fn a_shared_entity_ties_two_memories() {
    let store = store().await;
    facts(
        &store,
        &scope(),
        &[
            ALICE,
            "alice | grows | ripe tomatoes in the warm greenhouse",
        ],
    )
    .await;
    let found = store.unlinked(&query(0.5)).await.unwrap();
    assert_eq!(found.pool, 2);
    assert_eq!(texts(&found), Vec::new(), "alice ties them: {found:?}");
}

#[tokio::test]
async fn a_memory_that_names_no_entity_is_untied_and_left_out() {
    let store = store().await;
    facts(
        &store,
        &scope(),
        &[ALICE, "red tomatoes grow in the warm greenhouse"],
    )
    .await;
    let found = store.unlinked(&query(0.5)).await.unwrap();
    assert_eq!((found.pool, found.untied), (1, 1), "{found:?}");
    assert_eq!(found.pairs, Vec::new());
}

#[tokio::test]
async fn an_ended_version_and_another_scope_never_show() {
    let store = store().await;
    facts(&store, &scope(), &[ALICE, "carol | fixes | old bicycles"]).await;
    // The old version of carol ends. Its text was close to alice.
    store
        .apply(
            &scope(),
            replace(
                "carol | fixes | old bicycles",
                "carol | grows | ripe tomatoes in the warm greenhouse",
            ),
            &EditKey::new("swap"),
        )
        .await
        .unwrap();
    let unasked = MemoryScope::new("agent:assistant/unasked");
    facts(&store, &unasked, &[BOB]).await;
    let found = store.unlinked(&query(0.5)).await.unwrap();
    assert_eq!(found.pool, 2, "{found:?}");
    let pairs = texts(&found);
    assert_eq!(pairs.len(), 1, "{found:?}");
    assert!(pairs[0].0.starts_with("carol | grows"), "{pairs:?}");
    assert!(
        pairs
            .iter()
            .all(|(a, b)| !a.starts_with("bob") && !b.starts_with("bob"))
    );
}

#[tokio::test]
async fn too_small_a_pool_has_no_pairs() {
    let store = store().await;
    facts(&store, &scope(), &[ALICE]).await;
    let found = store.unlinked(&query(0.5)).await.unwrap();
    assert_eq!((found.pool, found.pairs.len()), (1, 0));
}

fn candidate(id: u64, label: &'static str) -> Candidate {
    Candidate {
        id,
        label,
        vector: PropertyValue::from(vec![1.0f32, 0.0]),
    }
}

#[test]
fn the_copy_leaves_out_lone_ties_and_hubs_and_ties_a_run_to_its_facts() {
    let mut ties = Ties::default();
    for id in 1..=70 {
        ties.pool.push(candidate(id, FACT));
    }
    ties.pool.push(candidate(100, EPISODE));
    // A tie of two memories, one of one, a hub of 66, a run in the pool and
    // a run outside it.
    ties.joins.insert(Tie::Entity(500), BTreeSet::from([1, 2]));
    ties.joins.insert(Tie::Entity(501), BTreeSet::from([3]));
    ties.joins.insert(Tie::Entity(502), (1..=66).collect());
    ties.joins
        .insert(Tie::Run(100), BTreeSet::from([4, 5, 100]));
    ties.joins.insert(Tie::Run(600), BTreeSet::from([6, 7]));
    // A run of more than MAX_DEGREE facts is no hub: one call wrote them.
    ties.joins.insert(Tie::Run(700), (1..=66).collect());
    let (rows, links, hubs) = copy(&ties);
    assert_eq!(hubs, vec![Tie::Entity(502)]);
    let middles: BTreeSet<u64> = rows
        .iter()
        .filter(|row| row.label == TIE)
        .map(|row| row.id)
        .collect();
    assert_eq!(middles, BTreeSet::from([500, 600, 700]));
    let edges: BTreeSet<(u64, u64)> = links
        .iter()
        .map(|link| (link.source, link.target))
        .collect();
    // Each tie links both ways, and a run in the pool links its facts with
    // no middle node.
    for pair in [
        (1, 500),
        (500, 1),
        (2, 500),
        (4, 100),
        (100, 4),
        (5, 100),
        (6, 600),
    ] {
        assert!(edges.contains(&pair), "{pair:?}");
    }
    assert!(
        !edges
            .iter()
            .any(|(a, b)| *a == 501 || *b == 501 || *a == 502 || *b == 502)
    );
    assert_eq!(rows.iter().filter(|row| row.label != TIE).count(), 71);
}

#[test]
fn a_pair_counts_once_and_a_pair_of_duplicates_shows_there() {
    let labels: HashMap<u64, &'static str> =
        HashMap::from([(1, FACT), (2, FACT), (3, EPISODE), (4, FACT)]);
    let found = vec![
        (1, 2, 0.95),
        (2, 1, 0.95),
        (1, 3, 0.8),
        (3, 1, 0.82),
        (4, 1, 0.6),
        (2, 2, 0.99),
    ];
    let (best, duplicates) = pairs(&found, &labels, 750);
    assert_eq!(duplicates, 1, "facts 1 and 2 are duplicates");
    assert_eq!(best.len(), 1);
    assert!(
        (best[&(1, 3)] - 0.82).abs() < f32::EPSILON,
        "the best score of the pair"
    );
}

/// Applies `fact` as a tool call of the run `run`.
async fn in_run(store: &AletheiaStores, run: &str, call: &str, fact: &str) {
    let context = autumn_harvest_agent::ToolContext::new(
        autumn_harvest_agent::message::RunId::new(run),
        call.to_owned(),
    );
    store
        .apply(&scope(), add(fact), &EditKey::for_call(&context))
        .await
        .unwrap();
}

/// Appends the episode of the run `id` with `text`.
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

#[tokio::test]
async fn facts_of_one_run_are_tied() {
    let store = store().await;
    in_run(&store, "inc:s1", "call_a", ALICE).await;
    in_run(&store, "inc:s1", "call_b", BOB).await;
    append(&store, "inc:s1", "the run that wrote the two facts").await;
    let found = store.unlinked(&query(0.5)).await.unwrap();
    assert_eq!(found.pool, 2, "{found:?}");
    assert_eq!(texts(&found), Vec::new(), "one run ties them: {found:?}");
}

#[tokio::test]
async fn an_episode_pairs_with_a_fact_that_shares_no_entity_with_it() {
    let store = store().await;
    facts(
        &store,
        &scope(),
        &[ALICE, "Barbara | builds | wooden boats on the lake"],
    )
    .await;
    // The episode names Barbara, so it ties to her fact. It is close to
    // alice's fact in meaning, but names neither alice nor her object. A
    // short name of one word is never mentioned, so the name is longer.
    append(
        &store,
        "inc:s2",
        "Barbara grows ripe tomatoes in a warm greenhouse",
    )
    .await;
    let found = store.unlinked(&query(0.3)).await.unwrap();
    assert_eq!(found.pool, 3, "{found:?}");
    let episodes: Vec<&Gap> = found
        .pairs
        .iter()
        .filter(|gap| {
            gap.newer.kind == RecallKind::Episode || gap.older.kind == RecallKind::Episode
        })
        .collect();
    assert_eq!(episodes.len(), 1, "{found:?}");
    let other = if episodes[0].newer.kind == RecallKind::Episode {
        &episodes[0].older
    } else {
        &episodes[0].newer
    };
    assert!(other.text.starts_with("alice"), "{found:?}");
}

#[tokio::test]
async fn an_entity_that_ties_most_of_the_pool_is_a_named_hub() {
    let store = store().await;
    let many: Vec<String> = (0..=MAX_DEGREE)
        .map(|n| format!("mark | keeps | jar{n}"))
        .collect();
    let list: Vec<&str> = many.iter().map(String::as_str).collect();
    facts(&store, &scope(), &list).await;
    let found = store.unlinked(&query(0.5)).await.unwrap();
    assert_eq!(
        (found.hub_count, found.hubs.as_slice()),
        (1, &[String::from("mark")][..]),
        "{found:?}"
    );
    // Mark ties nothing now, so the facts that share only mark are pairs.
    assert!(!found.pairs.is_empty() || found.duplicates > 0, "{found:?}");
}

#[tokio::test]
async fn a_run_with_an_episode_in_two_scopes_ties_its_fact_to_the_one_in_the_pool() {
    let store = store().await;
    facts(
        &store,
        &scope(),
        &["Barbara | builds | wooden boats on the lake"],
    )
    .await;
    in_run(&store, "inc:s9", "call_a", ALICE).await;
    // The run keeps an episode in another log first, then in this one.
    // Neither names alice, so only the run ties the fact to them.
    let other = MemoryScope::new("agent:assistant/other:episodes");
    store
        .append(
            &other,
            &EditKey::new("episode:other"),
            episode("inc:s9", "Barbara grows red tomatoes in a warm greenhouse"),
            50,
        )
        .await
        .unwrap();
    append(
        &store,
        "inc:s9",
        "Barbara grows red tomatoes in a warm greenhouse",
    )
    .await;
    let found = store.unlinked(&query(0.3)).await.unwrap();
    assert_eq!(found.pool, 3, "{found:?}");
    let tied = found.pairs.iter().any(|gap| {
        let kinds = [gap.newer.kind, gap.older.kind];
        kinds.contains(&RecallKind::Episode)
            && (gap.newer.text.starts_with("alice") || gap.older.text.starts_with("alice"))
    });
    assert!(!tied, "the run ties the fact to its episode: {found:?}");
}
