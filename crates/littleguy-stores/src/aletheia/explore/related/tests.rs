//! The `related` view: Prophet on the entity graph of the current facts.

use autumn_harvest_agent::memory::{EditKey, MemoryStore};

use super::super::super::tests::{add, recall, remove, scope, store};
use super::*;

/// Adds each fact of `facts`, one edit each.
async fn facts(store: &AletheiaStores, facts: &[&str]) {
    for fact in facts {
        store
            .apply(&scope(), add(fact), &EditKey::new(format!("fact:{fact}")))
            .await
            .unwrap();
    }
}

async fn related(store: &AletheiaStores, entity: &str, limit: usize) -> Relation {
    store
        .related(&Related {
            scopes: recall("", Vec::new()),
            entity: entity.to_owned(),
            limit,
        })
        .await
        .unwrap()
}

/// The rows of an answer about an entity, with its count of links.
fn rows(relation: &Relation) -> (&[RelatedRow], usize) {
    match relation {
        Relation::Entity { rows, linked, .. } => (rows, *linked),
        Relation::NoEntity => panic!("no entity"),
    }
}

fn names(relation: &Relation) -> Vec<&str> {
    rows(relation)
        .0
        .iter()
        .map(|row| row.name.as_str())
        .collect()
}

#[tokio::test]
async fn an_entity_that_shares_neighbours_but_no_fact_is_related() {
    let store = store().await;
    facts(
        &store,
        &[
            "alice | works with | bob",
            "bob | works with | carol",
            "alice | knows | dave",
            "dave | knows | carol",
            "erin | works with | bob",
        ],
    )
    .await;
    let found = related(&store, "alice", 10).await;
    assert_eq!(names(&found), vec!["carol", "erin"], "{found:?}");
    let (list, linked) = rows(&found);
    assert_eq!(linked, 2);
    // Carol shares bob (3 neighbours) and dave (2), so Adamic-Adar is
    // 1/ln 3 + 1/ln 2. Erin shares only bob.
    let carol = 1.0 / 3f64.ln() + 1.0 / 2f64.ln();
    assert!((list[0].strength - carol).abs() < 1e-3, "{:?}", list[0]);
    assert!((list[1].strength - 1.0 / 3f64.ln()).abs() < 1e-3);
    assert_eq!((list[0].shared, list[1].shared), (2, 1));
    // The rarest shared neighbour comes first.
    assert_eq!(list[0].via, vec!["dave", "bob"]);
    let bridges: Vec<&str> = list[0]
        .bridges
        .iter()
        .map(|hit| hit.text.as_str())
        .collect();
    assert_eq!(bridges.len(), 2, "{bridges:?}");
    assert!(
        bridges[0].starts_with("alice | knows | dave"),
        "{bridges:?}"
    );
    assert!(
        bridges[1].starts_with("dave | knows | carol"),
        "{bridges:?}"
    );
    assert!(list[0].bridges.iter().all(|hit| hit.current));
}

#[tokio::test]
async fn an_entity_that_shares_a_fact_is_never_related() {
    let store = store().await;
    // Tea and coffee are objects of one fact, so they share it.
    facts(&store, &["alice | likes | tea; coffee"]).await;
    let found = related(&store, "tea", 10).await;
    assert_eq!(names(&found), Vec::<&str>::new(), "{found:?}");
    assert_eq!(rows(&found).1, 2, "alice and coffee share the fact");
}

#[tokio::test]
async fn a_name_with_no_clean_entity_has_no_answer() {
    let store = store().await;
    facts(&store, &["Some Page | says | Paris [outside]"]).await;
    assert_eq!(related(&store, "zerg", 10).await, Relation::NoEntity);
    assert_eq!(related(&store, "Paris", 10).await, Relation::NoEntity);
    let error = store
        .related(&Related {
            scopes: recall("", Vec::new()),
            entity: String::from("   "),
            limit: 10,
        })
        .await
        .unwrap_err();
    assert_eq!(error.kind(), autumn_harvest_agent::ErrorKind::Tool);
}

#[tokio::test]
async fn outside_text_and_an_ended_fact_draw_no_edge() {
    let store = store().await;
    facts(
        &store,
        &[
            "alice | knows | bob",
            "bob | knows | carol [outside]",
            "bob | met | dave",
        ],
    )
    .await;
    assert_eq!(names(&related(&store, "alice", 10).await), vec!["dave"]);
    store
        .apply(&scope(), remove("bob | met | dave"), &EditKey::new("end"))
        .await
        .unwrap();
    let found = related(&store, "alice", 10).await;
    assert_eq!(names(&found), Vec::<&str>::new(), "{found:?}");
}

#[tokio::test]
async fn a_hub_is_not_a_path_and_never_a_row() {
    let store = store().await;
    let mut many: Vec<String> = (0..=MAX_DEGREE)
        .map(|n| format!("mark | knows | p{n}"))
        .collect();
    many.push(String::from("alice | knows | bob"));
    many.push(String::from("bob | knows | mark"));
    many.push(String::from("carol | knows | mark"));
    let list: Vec<&str> = many.iter().map(String::as_str).collect();
    facts(&store, &list).await;
    // Bob reaches mark, a hub: mark never shows. Bob is no hub.
    let found = related(&store, "alice", 10).await;
    assert_eq!(names(&found), Vec::<&str>::new(), "{found:?}");
    let Relation::Entity {
        hubs, hub_count, ..
    } = &found
    else {
        panic!("an entity");
    };
    assert_eq!((hubs.len(), *hub_count), (0, 0));
    // Carol shares only mark with bob, so the copy does not go past it.
    let found = related(&store, "carol", 10).await;
    assert_eq!(names(&found), Vec::<&str>::new(), "{found:?}");
    let Relation::Entity {
        hubs, hub_count, ..
    } = &found
    else {
        panic!("an entity");
    };
    assert_eq!(
        (hubs.as_slice(), *hub_count),
        (&[String::from("mark")][..], 1)
    );
}

#[tokio::test]
async fn one_thing_with_two_names_is_one_entity() {
    let store = store().await;
    facts(
        &store,
        &[
            "alice | knows | bob",
            "bob | knows | carol",
            "robert | knows | dave",
        ],
    )
    .await;
    assert_eq!(names(&related(&store, "alice", 10).await), vec!["carol"]);
    store
        .merge_entities(&scope(), "bob", "robert")
        .await
        .unwrap();
    let found = related(&store, "alice", 10).await;
    assert_eq!(names(&found), vec!["carol", "dave"], "{found:?}");
    assert_eq!(rows(&found).1, 1, "bob and robert are one neighbour");
}

#[tokio::test]
async fn the_limit_keeps_the_strongest_and_says_there_are_more() {
    let store = store().await;
    facts(
        &store,
        &[
            "alice | knows | bob",
            "alice | knows | dave",
            "bob | knows | carol",
            "dave | knows | carol",
            "bob | knows | erin",
        ],
    )
    .await;
    let found = related(&store, "alice", 1).await;
    assert_eq!(names(&found), vec!["carol"]);
    let Relation::Entity { more, .. } = found else {
        panic!("an entity");
    };
    assert!(more);
}

#[test]
fn ties_sort_by_shared_neighbours_then_by_id() {
    let mut found = vec![
        (9, 0.910_4, 1),
        (7, 0.910_41, 2),
        (3, 0.910_399, 2),
        (5, 2.0, 1),
    ];
    rank(&mut found);
    let ids: Vec<u64> = found.iter().map(|row| row.0).collect();
    // One thousandth: 0.910. Two shared beat one, and the smaller id comes
    // first between equals.
    assert_eq!(ids, vec![5, 3, 7, 9]);
}

/// The first read of `entity`, as `related` makes it.
async fn first(store: &AletheiaStores, entity: &str) -> Ego {
    let entity = entity.to_owned();
    store
        .db
        .read(move |tx| ego(tx, &recall("", Vec::new()), &entity))
        .await
        .unwrap()
        .unwrap()
}

/// The answer for the first read `ego` and the candidates `found`, as the
/// store is now.
async fn now(store: &AletheiaStores, ego: Ego, found: Vec<(u64, f64, usize)>) -> Relation {
    store
        .db
        .read(move |tx| answer(tx, &ego, &found, &recall("", Vec::new()), 10))
        .await
        .unwrap()
}

/// The representative of the entity `name`.
async fn id_of(store: &AletheiaStores, name: &str) -> u64 {
    first(store, name).await.rep
}

#[tokio::test]
async fn a_merge_while_the_copy_runs_never_shows_the_entity_as_related_to_itself() {
    for (older, newer) in [("bob", "robert"), ("robert", "bob")] {
        let store = store().await;
        // The first fact makes the smaller id.
        facts(
            &store,
            &[
                &format!("{older} | knows | carol"),
                &format!("{newer} | knows | dave"),
                "carol | knows | dave",
            ],
        )
        .await;
        let ego = first(&store, newer).await;
        let candidate = id_of(&store, older).await;
        store.merge_entities(&scope(), newer, older).await.unwrap();
        let found = now(&store, ego, vec![(candidate, 1.0, 1)]).await;
        assert_eq!(names(&found), Vec::<&str>::new(), "{older}: {found:?}");
    }
}

#[tokio::test]
async fn a_clear_while_the_copy_runs_leaves_no_entity() {
    let store = store().await;
    facts(&store, &["alice | knows | bob", "bob | knows | carol"]).await;
    let ego = first(&store, "alice").await;
    let carol = id_of(&store, "carol").await;
    store.clear(&scope()).await.unwrap();
    assert_eq!(
        now(&store, ego, vec![(carol, 1.0, 1)]).await,
        Relation::NoEntity
    );
}

#[tokio::test]
async fn a_fact_written_or_ended_while_the_copy_runs_counts() {
    let store = store().await;
    facts(
        &store,
        &[
            "alice | knows | bob",
            "bob | knows | carol",
            "bob | knows | dave",
        ],
    )
    .await;
    let ego = first(&store, "alice").await;
    let (carol, dave) = (id_of(&store, "carol").await, id_of(&store, "dave").await);
    // A new fact links alice to carol, and the bridge to dave ends.
    facts(&store, &["alice | met | carol"]).await;
    store
        .apply(&scope(), remove("bob | knows | dave"), &EditKey::new("end"))
        .await
        .unwrap();
    let found = now(&store, ego, vec![(carol, 1.0, 1), (dave, 1.0, 1)]).await;
    assert_eq!(names(&found), vec!["dave"], "{found:?}");
    let (list, linked) = rows(&found);
    assert_eq!(linked, 2, "bob and carol");
    let bridges: Vec<&str> = list[0]
        .bridges
        .iter()
        .map(|hit| hit.text.as_str())
        .collect();
    assert_eq!(bridges.len(), 1, "the ended bridge is gone: {bridges:?}");
    assert!(bridges[0].starts_with("alice | knows | bob"), "{bridges:?}");
}

#[tokio::test]
async fn a_long_history_makes_a_hub_however_few_its_neighbours() {
    let store = store().await;
    facts(&store, &["alice | knows | bob", "bob | knows | carol"]).await;
    // Each edit ends a version of one fact, and an ended version keeps its
    // edges.
    let mut last = String::from("bob | knows | carol");
    for n in 0..=MAX_FACTS {
        let next = format!("bob | knows | carol ({n})");
        store
            .apply(
                &scope(),
                super::super::super::tests::replace(&last, &next),
                &EditKey::new(format!("v{n}")),
            )
            .await
            .unwrap();
        last = next;
    }
    let found = related(&store, "alice", 10).await;
    let Relation::Entity { hub_count, .. } = &found else {
        panic!("an entity");
    };
    assert_eq!(*hub_count, 1, "bob reads past MAX_FACTS facts: {found:?}");
}

#[test]
fn a_refusal_names_the_cap_and_how_to_ask_for_less() {
    let error = too_big(MAX_ENTITIES + 1);
    assert_eq!(error.kind(), autumn_harvest_agent::ErrorKind::Refused);
    assert!(error.to_string().contains(HINT), "{error}");
    assert!(error.to_string().contains("2000"), "{error}");
}
