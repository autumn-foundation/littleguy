//! The views of `explore` (ADR `explore-the-memory`). Each view shows only
//! current nodes of the scopes of the caller.

use autumn_harvest_agent::episode::EpisodeStore;
use autumn_harvest_agent::memory::{EditKey, MemoryScope, MemoryStore};

use super::super::tests::{add, episode, log_scope, recall, remove, replace, scope, store};
use super::*;

/// The scopes of the owner `mark`.
fn scopes() -> Recall {
    recall("", Vec::new())
}

/// A scope that no call of these tests asks for. The database holds one
/// owner, so this is a scope that the views must not read, not an owner.
fn other() -> MemoryScope {
    MemoryScope::new("agent:assistant/ruth")
}

/// Adds each fact of `facts` to `scope`, one edit each.
async fn facts_in(store: &AletheiaStores, scope: &MemoryScope, facts: &[&str]) {
    for fact in facts {
        store
            .apply(
                scope,
                add(fact),
                &EditKey::new(format!("{}:{fact}", scope.as_str())),
            )
            .await
            .unwrap();
    }
}

/// Appends each text of `texts` to the episode log, oldest first.
async fn episodes(store: &AletheiaStores, texts: &[&str]) {
    for (n, text) in texts.iter().enumerate() {
        store
            .append(
                &log_scope(),
                &EditKey::new(format!("episode:{n}")),
                episode(&format!("e{n}"), text),
                50,
            )
            .await
            .unwrap();
    }
}

fn texts(hits: &[Recalled]) -> Vec<&str> {
    hits.iter().map(|hit| hit.text.as_str()).collect()
}

/// The id of the current node nearest to `text`, as a view finds it before
/// an edit can end it.
async fn id_of(store: &AletheiaStores, text: &str) -> u64 {
    let vector = store.embed_one(text).await.unwrap();
    let found = store
        .nearest(&vector, &scopes(), &RecallKind::ALL, 1)
        .await
        .unwrap();
    assert_eq!(found[0].1.text, text);
    found[0].0
}

fn duplicates(topic: Option<&str>) -> Duplicates {
    Duplicates {
        scopes: scopes(),
        topic: topic.map(str::to_owned),
        threshold: 0.9,
        limit: 10,
    }
}

#[tokio::test]
async fn duplicates_pairs_two_facts_that_say_the_same_thing() {
    let store = store().await;
    facts_in(
        &store,
        &scope(),
        &[
            "Mark drinks green tea every morning",
            "Mark rides a red bicycle to work",
            "every morning Mark drinks green tea",
        ],
    )
    .await;
    let (pairs, more) = store.duplicates(&duplicates(None)).await.unwrap();
    assert_eq!(more, 0);
    assert_eq!(pairs.len(), 1, "{pairs:?}");
    assert_eq!(pairs[0].older.text, "Mark drinks green tea every morning");
    assert_eq!(pairs[0].newer.text, "every morning Mark drinks green tea");
    assert!(pairs[0].score >= 0.9, "{}", pairs[0].score);
    // A topic picks the candidates, and finds the same pair.
    let (by_topic, _) = store
        .duplicates(&duplicates(Some("green tea")))
        .await
        .unwrap();
    assert_eq!(by_topic, pairs);
}

#[tokio::test]
async fn duplicates_never_pairs_another_scope_or_an_ended_version() {
    let store = store().await;
    facts_in(&store, &scope(), &["Mark drinks green tea every morning"]).await;
    // The same words in a scope that the call does not ask.
    facts_in(&store, &other(), &["Mark drinks green tea every morning"]).await;
    // A fact that the owner replaced with nearly the same words: the old
    // version ends, so only one version is current.
    facts_in(&store, &scope(), &["Mark rides a red bicycle to work"]).await;
    store
        .apply(
            &scope(),
            replace(
                "Mark rides a red bicycle to work",
                "Mark rides a red bicycle to work daily",
            ),
            &EditKey::new("replace-bike"),
        )
        .await
        .unwrap();
    let (pairs, more) = store.duplicates(&duplicates(None)).await.unwrap();
    assert_eq!((pairs, more), (Vec::new(), 0));
    // A call that asks only that scope sees no pair either.
    let mut theirs = duplicates(None);
    theirs.scopes.facts = other();
    assert_eq!(store.duplicates(&theirs).await.unwrap().0, Vec::new());
}

#[tokio::test]
async fn duplicates_finds_a_pair_behind_closer_facts_of_scopes_it_does_not_ask() {
    let store = store().await;
    let ours = [
        "Mark drinks green tea every morning",
        "every morning Mark drinks green tea",
    ];
    // Six scopes that the call does not ask hold the same words. Each is
    // at least as close to
    // a candidate as its duplicate, more than the neighbours of a search.
    for n in 0..6 {
        let theirs = MemoryScope::new(format!("agent:assistant/unasked{n}"));
        facts_in(&store, &theirs, &ours).await;
    }
    facts_in(&store, &scope(), &ours).await;
    for topic in [None, Some("green tea")] {
        let (pairs, more) = store.duplicates(&duplicates(topic)).await.unwrap();
        assert_eq!((pairs.len(), more), (1, 0), "{topic:?}: {pairs:?}");
        assert_eq!(pairs[0].older.text, ours[0]);
        assert_eq!(pairs[0].newer.text, ours[1]);
    }
}

#[tokio::test]
async fn duplicates_of_an_empty_memory_is_empty_and_a_blank_topic_is_refused() {
    let store = store().await;
    assert_eq!(
        store.duplicates(&duplicates(None)).await.unwrap(),
        (Vec::new(), 0)
    );
    let error = store.duplicates(&duplicates(Some("  "))).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Tool);
}

#[tokio::test]
async fn duplicates_shows_each_pair_once_and_counts_the_pairs_past_the_limit() {
    let store = store().await;
    facts_in(
        &store,
        &scope(),
        &[
            "Mark drinks green tea every morning",
            "every morning Mark drinks green tea",
            "Mark rides a red bicycle to work",
            "to work Mark rides a red bicycle",
        ],
    )
    .await;
    let mut one = duplicates(None);
    one.limit = 1;
    let (pairs, more) = store.duplicates(&one).await.unwrap();
    assert_eq!((pairs.len(), more), (1, 1));
    let (all, _) = store.duplicates(&duplicates(None)).await.unwrap();
    assert_eq!(all.len(), 2, "each pair once, never twice: {all:?}");
}

fn typical(topic: &str, pool: usize, limit: usize) -> Typical {
    Typical {
        scopes: scopes(),
        topic: topic.to_owned(),
        pool,
        limit,
    }
}

#[tokio::test]
async fn typical_puts_the_odd_node_among_the_outliers() {
    let store = store().await;
    facts_in(
        &store,
        &scope(),
        &[
            "Mark drinks green tea",
            "Mark drinks green tea at noon",
            "Mark drinks green tea at night",
            "Mark drinks green tea with Ruth",
            "the tea shop in Lisbon closes early",
        ],
    )
    .await;
    let shape = store
        .typical(&typical("Mark drinks green tea", 5, 2))
        .await
        .unwrap();
    assert_eq!(shape.pool, 5);
    assert_eq!(shape.core.len(), 2);
    // The side holds two, but only one node stands apart.
    assert_eq!(
        texts(&shape.outliers),
        ["the tea shop in Lisbon closes early"]
    );
    for hit in &shape.core {
        assert!(
            !shape.outliers.iter().any(|out| out.text == hit.text),
            "{hit:?}"
        );
        assert!(hit.score >= shape.outliers[0].score);
    }
    assert!(shape.core[0].score >= shape.core[1].score);
}

#[tokio::test]
async fn typical_of_a_small_pool_has_no_outliers_and_of_nothing_is_empty() {
    let store = store().await;
    assert_eq!(
        store.typical(&typical("tea", 20, 3)).await.unwrap(),
        Shape::default()
    );
    facts_in(
        &store,
        &scope(),
        &["Mark drinks green tea", "Mark likes tea"],
    )
    .await;
    // Tea in a scope that the call does not ask stays out of the pool.
    facts_in(&store, &other(), &["Ruth drinks green tea"]).await;
    let shape = store.typical(&typical("tea", 20, 3)).await.unwrap();
    assert_eq!(shape.pool, 2);
    assert_eq!((shape.core.len(), shape.outliers.len()), (2, 0));
}

#[tokio::test]
async fn typical_of_an_even_pool_has_no_outliers() {
    let store = store().await;
    facts_in(
        &store,
        &scope(),
        &[
            "Mark drinks green tea at one",
            "Mark drinks green tea at two",
            "Mark drinks green tea at six",
            "Mark drinks green tea at ten",
            "Mark drinks green tea at noon",
            "Mark drinks green tea at night",
        ],
    )
    .await;
    let shape = store
        .typical(&typical("Mark drinks green tea", 20, 10))
        .await
        .unwrap();
    assert_eq!(
        (shape.core.len(), shape.outliers.len()),
        (6, 0),
        "{shape:?}"
    );
}

#[tokio::test]
async fn typical_scores_the_pool_again_and_leaves_out_a_version_that_ended_under_it() {
    let store = store().await;
    facts_in(
        &store,
        &scope(),
        &[
            "Mark drinks green tea",
            "Mark drinks green tea at noon",
            "Mark drinks green tea at night",
            "Mark drinks green tea with Ruth",
        ],
    )
    .await;
    let mut ids = Vec::new();
    for text in [
        "Mark drinks green tea",
        "Mark drinks green tea at noon",
        "Mark drinks green tea at night",
        "Mark drinks green tea with Ruth",
    ] {
        ids.push(id_of(&store, text).await);
    }
    // An edit ends the last fact after the pool found it. Its old node
    // keeps its vector, so Archetype still scores it.
    store
        .apply(
            &scope(),
            replace(
                "Mark drinks green tea with Ruth",
                "Mark drinks black tea with Ruth",
            ),
            &EditKey::new("replace-green"),
        )
        .await
        .unwrap();
    let shape = store
        .shape(ids, &typical("Mark drinks green tea", 4, 3))
        .await
        .unwrap();
    assert_eq!(shape.pool, 3, "{shape:?}");
    for hit in shape.core.iter().chain(&shape.outliers) {
        assert!(hit.current, "{hit:?}");
        assert_ne!(hit.text, "Mark drinks green tea with Ruth");
    }
}

fn thread(topic: &str) -> Thread {
    Thread {
        scopes: scopes(),
        topic: topic.to_owned(),
        depth: 3,
        threshold: 0.3,
        limit: 10,
    }
}

#[tokio::test]
async fn thread_follows_the_episodes_and_stops_where_the_topic_turns() {
    let store = store().await;
    episodes(
        &store,
        &[
            "we planned the trip to Lisbon in May",
            "we booked the flights for the trip to Lisbon",
            "we booked a hotel in Lisbon for the trip",
            "the dentist moved the appointment to Friday",
        ],
    )
    .await;
    // The hashing embedder of the tests scores the dentist near 0.4, from
    // the words that the two share, and the plan near 0.49.
    let mut lisbon = thread("booked the flights for the trip to Lisbon");
    lisbon.threshold = 0.45;
    let found = store.thread(&lisbon).await.unwrap();
    assert_eq!(
        found.seed.as_ref().map(|seed| seed.text.as_str()),
        Some("we booked the flights for the trip to Lisbon")
    );
    assert!(
        texts(&found.inside).contains(&"we planned the trip to Lisbon in May"),
        "{found:?}"
    );
    assert!(
        texts(&found.inside).contains(&"we booked a hotel in Lisbon for the trip"),
        "{found:?}"
    );
    // The walk stops at the dentist: it is the edge of the thread.
    assert_eq!(
        texts(&found.edge),
        vec!["the dentist moved the appointment to Friday"]
    );
    for hit in found.inside.iter().chain(&found.edge) {
        assert!(hit.current);
        assert_eq!(hit.kind, RecallKind::Episode);
    }
}

#[tokio::test]
async fn thread_never_shows_an_ended_version_and_an_empty_memory_has_no_seed() {
    let store = store().await;
    assert_eq!(
        store.thread(&thread("tea")).await.unwrap(),
        Threaded::default()
    );
    facts_in(&store, &scope(), &["Mark drinks green tea every morning"]).await;
    store
        .apply(
            &scope(),
            replace(
                "Mark drinks green tea every morning",
                "Mark drinks green tea every morning and night",
            ),
            &EditKey::new("replace-tea"),
        )
        .await
        .unwrap();
    let found = store.thread(&thread("green tea morning")).await.unwrap();
    assert_eq!(
        found.seed.map(|seed| seed.text),
        Some(String::from(
            "Mark drinks green tea every morning and night"
        ))
    );
    // The walk reaches the old version through `REPLACES`, and leaves it out.
    assert_eq!(found.inside, Vec::new());
    assert_eq!(found.edge, Vec::new());
}

#[tokio::test]
async fn a_walk_from_a_seed_that_ended_or_went_is_none() {
    let store = store().await;
    facts_in(
        &store,
        &scope(),
        &["Mark drinks green tea every morning", "Mark walks to work"],
    )
    .await;
    let green = id_of(&store, "Mark drinks green tea every morning").await;
    let walk = id_of(&store, "Mark walks to work").await;
    let query = thread("green tea morning");
    // A current seed walks.
    let found = store.walk(green, 0.9, &query).await.unwrap().unwrap();
    assert_eq!(
        found.seed.map(|seed| (seed.text, seed.score, seed.current)),
        Some((
            String::from("Mark drinks green tea every morning"),
            0.9,
            true
        ))
    );
    // An edit ends the seed after `nearest` found it.
    store
        .apply(
            &scope(),
            replace(
                "Mark drinks green tea every morning",
                "Mark drinks green tea every night",
            ),
            &EditKey::new("replace-tea"),
        )
        .await
        .unwrap();
    assert_eq!(store.walk(green, 0.9, &query).await.unwrap(), None);
    // The next try of `thread` finds the new version.
    assert_eq!(
        store
            .thread(&query)
            .await
            .unwrap()
            .seed
            .map(|seed| seed.text),
        Some(String::from("Mark drinks green tea every night"))
    );
    // A clear retracts the seed: the walk is none, not an error.
    MemoryStore::clear(&store, &scope()).await.unwrap();
    assert_eq!(store.walk(walk, 0.9, &query).await.unwrap(), None);
}

#[tokio::test]
async fn thread_never_shows_the_episodes_of_a_scope_it_does_not_ask() {
    let store = store().await;
    let theirs = MemoryScope::new("agent:assistant/ruth:episodes");
    for (n, text) in [
        "we booked the flights for the trip to Lisbon",
        "we booked a hotel in Lisbon for the trip",
    ]
    .iter()
    .enumerate()
    {
        store
            .append(
                &theirs,
                &EditKey::new(format!("ruth:{n}")),
                episode(&format!("r{n}"), text),
                50,
            )
            .await
            .unwrap();
    }
    // The owner has no episode of the topic yet.
    assert_eq!(
        store.thread(&thread("flights to Lisbon")).await.unwrap(),
        Threaded::default()
    );
    episodes(
        &store,
        &[
            "we planned the trip to Lisbon in May",
            "we booked the flights for the trip to Lisbon",
        ],
    )
    .await;
    let found = store.thread(&thread("flights to Lisbon")).await.unwrap();
    assert_eq!(
        found.seed.as_ref().map(|seed| seed.text.as_str()),
        Some("we booked the flights for the trip to Lisbon")
    );
    assert!(
        !texts(&found.inside)
            .iter()
            .chain(&texts(&found.edge))
            .any(|text| *text == "we booked a hotel in Lisbon for the trip"),
        "{found:?}"
    );
    assert_eq!(
        texts(&found.inside),
        vec!["we planned the trip to Lisbon in May"]
    );
}

#[tokio::test]
async fn thread_counts_the_rows_past_the_limit() {
    let store = store().await;
    episodes(
        &store,
        &[
            "the trip to Lisbon day one",
            "the trip to Lisbon day two",
            "the trip to Lisbon day three",
            "the trip to Lisbon day four",
        ],
    )
    .await;
    let mut one = thread("the trip to Lisbon day two");
    one.limit = 1;
    let found = store.thread(&one).await.unwrap();
    assert_eq!(found.inside.len(), 1);
    assert_eq!(found.more_inside, 2, "{found:?}");
}

fn stale(limit: usize) -> Stale {
    Stale {
        scopes: scopes(),
        limit,
        now_ms: super::super::now_ms() + 86_400_000,
    }
}

#[tokio::test]
async fn stale_of_a_young_memory_lists_its_facts_with_too_little_data() {
    let store = store().await;
    facts_in(&store, &scope(), &["Mark drinks tea", "Mark likes rivers"]).await;
    facts_in(&store, &other(), &["Ruth drinks coffee"]).await;
    let found = store.stale(&stale(10)).await.unwrap();
    assert!(found.insufficient_data);
    assert_eq!(found.half_life_days, None);
    assert_eq!(
        (found.observations, found.changed, found.current),
        (2, 0, 2)
    );
    assert_eq!(found.oldest.len(), 2);
    assert!(found.oldest.iter().all(|old| old.survival.is_none()));
    assert!(found.oldest[0].age_days >= found.oldest[1].age_days);
    assert!(
        found.oldest[0].age_days > 0.99,
        "{}",
        found.oldest[0].age_days
    );
}

#[tokio::test]
async fn stale_gives_a_half_life_when_most_versions_ended() {
    let store = store().await;
    let words: Vec<String> = (0..24)
        .map(|n| format!("Mark read book number {n:02}"))
        .collect();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    facts_in(&store, &scope(), &words).await;
    for (n, word) in words.iter().take(20).enumerate() {
        store
            .apply(&scope(), remove(word), &EditKey::new(format!("rm{n}")))
            .await
            .unwrap();
    }
    let found = store.stale(&stale(3)).await.unwrap();
    assert!(!found.insufficient_data);
    assert_eq!(
        (found.observations, found.changed, found.current),
        (24, 20, 4)
    );
    assert!(found.half_life_days.is_some(), "{found:?}");
    assert_eq!(found.oldest.len(), 3);
    assert_eq!(found.more, 1);
    let survival = found.oldest[0].survival.unwrap();
    assert!((0.0..=1.0).contains(&survival), "{survival}");
}

#[cfg(feature = "entity-graph")]
mod about {
    use super::*;

    fn about(entity: &str, topic: Option<&str>) -> About {
        About {
            scopes: scopes(),
            entity: entity.to_owned(),
            topic: topic.map(str::to_owned),
            limit: 10,
        }
    }

    fn rows(known: &Known) -> Vec<(&str, Role, bool)> {
        match known {
            Known::Entity { rows, .. } => rows
                .iter()
                .map(|row| (row.hit.text.as_str(), row.role, row.outside))
                .collect(),
            Known::NoEntity => Vec::new(),
        }
    }

    #[tokio::test]
    async fn about_reads_the_facts_of_an_entity_by_role() {
        let store = store().await;
        facts_in(
            &store,
            &scope(),
            &[
                "Mark | owns | zerg",
                "zerg | runs on | AletheiaDB",
                "Mark | drinks | tea",
            ],
        )
        .await;
        let known = store.about(&about("zerg", None)).await.unwrap();
        let Known::Entity { name, more, .. } = &known else {
            panic!("{known:?}");
        };
        assert_eq!(name, "zerg");
        assert!(!more);
        let mut found = rows(&known);
        found.sort_by_key(|row| row.0);
        assert_eq!(
            found,
            vec![
                ("Mark | owns | zerg", Role::Object, false),
                ("zerg | runs on | AletheiaDB", Role::Subject, false),
            ]
        );
        assert_eq!(
            store.about(&about("Lisbon", None)).await.unwrap(),
            Known::NoEntity
        );
    }

    fn named(known: &Known) -> Option<&str> {
        match known {
            Known::Entity { name, .. } => Some(name),
            Known::NoEntity => None,
        }
    }

    #[tokio::test]
    async fn about_finds_a_name_typed_without_its_accents() {
        let store = store().await;
        facts_in(
            &store,
            &scope(),
            &[
                "Mark | visited | São Paulo",
                "Mark | knows | Zoë",
                "Mark | met | René",
                "Mark | wrote | Rene",
                "Mark | likes | Noël",
                "Mark | dislikes | Noèl",
                "Some Page | names | Zoé [outside]",
                "Some Page | names | Chloé [outside]",
            ],
        )
        .await;
        for (asked, found) in [
            ("sao paulo", Some("São Paulo")),
            ("SÃO PAULO", Some("São Paulo")),
            // The name in decomposed form.
            ("Sa\u{0303}o Paulo", Some("São Paulo")),
            // A clean entity goes before one that only a page names.
            ("Zoe", Some("Zoë")),
            ("Zoé", Some("Zoé")),
            ("Chloe", Some("Chloé")),
            // The exact name goes first.
            ("Rene", Some("Rene")),
            ("René", Some("René")),
            // Two things fit, so the view does not guess.
            ("Noel", None),
            ("Lisboa", None),
        ] {
            let known = store.about(&about(asked, None)).await.unwrap();
            assert_eq!(named(&known), found, "{asked}");
        }
        // The owner says that the two are one, so there is no guess left.
        // A merge itself takes only the exact names.
        assert!(
            store
                .merge_entities(&scope(), "Noel", "Mark")
                .await
                .is_err()
        );
        store
            .merge_entities(&scope(), "Noël", "Noèl")
            .await
            .unwrap();
        let known = store.about(&about("Noel", None)).await.unwrap();
        assert_eq!(rows(&known).len(), 2, "{known:?}");
    }

    #[tokio::test]
    async fn about_ranks_by_the_topic_and_leaves_out_ended_facts_and_other_scopes() {
        let store = store().await;
        facts_in(
            &store,
            &scope(),
            &[
                "Mark | drinks | green tea",
                "Mark | rides | a red bicycle",
                "Mark | owns | zerg",
            ],
        )
        .await;
        store
            .apply(
                &scope(),
                remove("Mark | owns | zerg"),
                &EditKey::new("rm-zerg"),
            )
            .await
            .unwrap();
        facts_in(&store, &other(), &["Mark | sells | bread"]).await;
        let known = store
            .about(&about("Mark", Some("green tea")))
            .await
            .unwrap();
        let found = rows(&known);
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!(
            found[0],
            ("Mark | drinks | green tea", Role::Subject, false)
        );
        let Known::Entity { rows, .. } = &known else {
            panic!("{known:?}");
        };
        assert!(rows[0].hit.score >= rows[1].hit.score);
        let mut one = about("Mark", Some("green tea"));
        one.limit = 1;
        let Known::Entity { rows, more, .. } = store.about(&one).await.unwrap() else {
            panic!("an entity");
        };
        assert_eq!(rows.len(), 1);
        assert!(more);
    }

    #[tokio::test]
    async fn about_marks_a_fact_of_outside_text() {
        let store = store().await;
        facts_in(
            &store,
            &scope(),
            &["Mark | owns | zerg", "Some Page | says | zerg [outside]"],
        )
        .await;
        let known = store.about(&about("zerg", None)).await.unwrap();
        let mut found = rows(&known);
        found.sort_by_key(|row| row.0);
        assert_eq!(
            found,
            vec![
                ("Mark | owns | zerg", Role::Object, false),
                ("Some Page | says | zerg [outside]", Role::Object, true),
            ]
        );
    }

    #[tokio::test]
    async fn about_reads_the_episodes_that_mention_the_entity() {
        let store = store().await;
        facts_in(&store, &scope(), &["Mark | owns | zerg"]).await;
        episodes(&store, &["we deployed zerg to the fleet today"]).await;
        let known = store.about(&about("zerg", None)).await.unwrap();
        let found = rows(&known);
        assert!(
            found.contains(&("we deployed zerg to the fleet today", Role::Mentions, false)),
            "{found:?}"
        );
    }

    #[tokio::test]
    async fn about_with_no_topic_lists_the_newest_first_and_says_when_more_wait() {
        let store = store().await;
        facts_in(
            &store,
            &scope(),
            &[
                "zerg | runs on | AletheiaDB",
                "zerg | speaks | English",
                "zerg | lives in | Lisbon",
            ],
        )
        .await;
        let mut one = about("zerg", None);
        one.limit = 1;
        let known = store.about(&one).await.unwrap();
        let Known::Entity {
            rows: found, more, ..
        } = &known
        else {
            panic!("{known:?}");
        };
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].hit.text, "zerg | lives in | Lisbon");
        assert!(more);
        let known = store.about(&about("zerg", None)).await.unwrap();
        let Known::Entity {
            rows: found, more, ..
        } = &known
        else {
            panic!("{known:?}");
        };
        assert_eq!(found.len(), 3);
        assert!(!more);
        assert!(
            found
                .iter()
                .all(|row| row.hit.score == 0.0 && row.hit.current)
        );
    }
}

/// The walk of the hybrid query starts again at each member of a group, so
/// a node can come twice. Each id comes once, with its best score.
#[cfg(feature = "entity-graph")]
#[test]
fn unique_keeps_each_id_once_with_its_best_score_closest_first() {
    let found = super::about::unique(vec![(7, 0.2), (3, 0.9), (7, 0.8), (5, 0.5), (3, 0.1)]);
    assert_eq!(found, vec![(3, 0.9), (7, 0.8), (5, 0.5)]);
    assert_eq!(super::about::unique(Vec::new()), Vec::new());
}
