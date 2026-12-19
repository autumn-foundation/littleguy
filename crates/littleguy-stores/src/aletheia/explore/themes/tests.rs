//! The `themes` view: Cartographer on a copy of the memory of the caller.

use autumn_harvest_agent::episode::EpisodeStore;
use autumn_harvest_agent::memory::{EditKey, MemoryScope, MemoryStore};

use super::super::super::tests::{add, episode, log_scope, recall, replace, scope, store};
use super::*;

const TEA: [&str; 3] = [
    "Mark drinks green tea every morning",
    "green tea with honey every morning for Mark",
    "Mark brews green tea every morning",
];

const BIKE: [&str; 3] = [
    "Mark rides a red bicycle to work",
    "the red bicycle of Mark needs new tyres",
    "Mark parks the red bicycle at work",
];

fn themes(topic: Option<&str>, count: usize, pool: usize, limit: usize) -> Themes {
    Themes {
        scopes: recall("", Vec::new()),
        topic: topic.map(str::to_owned),
        count,
        pool,
        limit,
    }
}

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

fn texts(theme: &Theme) -> Vec<&str> {
    theme.members.iter().map(|hit| hit.text.as_str()).collect()
}

/// Whether each member of each theme speaks of one topic only.
fn apart(map: &Map) -> bool {
    map.themes.iter().all(|theme| {
        let tea = texts(theme).iter().all(|text| text.contains("tea"));
        let bike = texts(theme).iter().all(|text| text.contains("bicycle"));
        tea || bike
    })
}

#[tokio::test]
async fn themes_puts_two_topics_apart_with_the_closest_member_first() {
    let store = store().await;
    facts_in(&store, &scope(), &TEA).await;
    facts_in(&store, &scope(), &BIKE).await;
    let map = store.themes(&themes(None, 2, 300, 10)).await.unwrap();
    assert_eq!(map.pool, 6);
    assert_eq!(map.total, Some(6));
    assert_eq!(map.themes.len(), 2, "{map:?}");
    assert!(apart(&map), "{map:?}");
    for theme in &map.themes {
        assert_eq!((theme.size, theme.more), (3, 0));
        assert!(theme.members.iter().all(|hit| hit.current));
        assert!(
            theme
                .members
                .windows(2)
                .all(|pair| pair[0].score >= pair[1].score),
            "{theme:?}"
        );
        assert!(theme.members.iter().all(|hit| hit.score.is_finite()));
    }
}

#[tokio::test]
async fn themes_holds_each_kind_of_the_caller() {
    let store = store().await;
    facts_in(&store, &scope(), &TEA).await;
    store
        .append(
            &log_scope(),
            &EditKey::new("episode:0"),
            episode("e0", "Mark asked about green tea every morning"),
            50,
        )
        .await
        .unwrap();
    let map = store.themes(&themes(None, 2, 300, 10)).await.unwrap();
    assert_eq!(map.total, Some(4));
    let kinds: Vec<RecallKind> = map
        .themes
        .iter()
        .flat_map(|theme| theme.members.iter().map(|hit| hit.kind))
        .collect();
    assert!(kinds.contains(&RecallKind::Episode), "{map:?}");
    assert!(kinds.contains(&RecallKind::Fact), "{map:?}");
}

#[tokio::test]
async fn themes_never_shows_another_scope_or_an_ended_version() {
    let store = store().await;
    facts_in(&store, &scope(), &TEA).await;
    facts_in(&store, &scope(), &[BIKE[0]]).await;
    store
        .apply(
            &scope(),
            replace(BIKE[0], "Mark rides a blue bicycle to work"),
            &EditKey::new("replace-bike"),
        )
        .await
        .unwrap();
    // A scope that the call does not ask holds the same words and a topic
    // of its own.
    let ruth = MemoryScope::new("agent:assistant/ruth");
    facts_in(&store, &ruth, &BIKE).await;
    facts_in(&store, &ruth, &["Ruth sails a small boat on the lake"]).await;
    for topic in [None, Some("bicycle")] {
        let map = store.themes(&themes(topic, 3, 300, 10)).await.unwrap();
        let shown: Vec<&str> = map.themes.iter().flat_map(texts).collect();
        assert!(!shown.contains(&BIKE[0]), "{shown:?}");
        assert!(!shown.iter().any(|text| text.contains("Ruth")), "{shown:?}");
        assert!(!shown.contains(&BIKE[1]), "{shown:?}");
        if topic.is_none() {
            assert_eq!(map.total, Some(4));
            assert!(shown.contains(&"Mark rides a blue bicycle to work"));
            assert_eq!(shown.len(), 4, "{shown:?}");
        }
    }
}

#[tokio::test]
async fn themes_of_an_empty_memory_is_empty_and_a_blank_topic_is_refused() {
    let store = store().await;
    let map = store.themes(&themes(None, 4, 300, 3)).await.unwrap();
    assert_eq!(
        map,
        Map {
            themes: Vec::new(),
            pool: 0,
            total: Some(0),
        }
    );
    let by_topic = store
        .themes(&themes(Some("green tea"), 4, 300, 3))
        .await
        .unwrap();
    assert_eq!((by_topic.pool, by_topic.total), (0, None));
    let error = store
        .themes(&themes(Some("  "), 4, 300, 3))
        .await
        .unwrap_err();
    assert_eq!(error.kind(), autumn_harvest_agent::ErrorKind::Tool);
}

#[tokio::test]
async fn themes_takes_the_newest_pool_and_counts_the_members_past_the_limit() {
    let store = store().await;
    facts_in(&store, &scope(), &TEA).await;
    facts_in(&store, &scope(), &BIKE).await;
    let map = store.themes(&themes(None, 2, 4, 1)).await.unwrap();
    assert_eq!((map.pool, map.total), (4, Some(6)));
    let sizes: usize = map.themes.iter().map(|theme| theme.size).sum();
    assert_eq!(sizes, 4);
    for theme in &map.themes {
        assert_eq!(theme.members.len(), 1);
        assert_eq!(theme.more, theme.size - 1);
    }
    // The newest facts are the three of the bicycle and the last of tea.
    let shown: Vec<&str> = map.themes.iter().flat_map(texts).collect();
    assert!(
        !shown.contains(&TEA[0]) && !shown.contains(&TEA[1]),
        "{shown:?}"
    );
}

#[tokio::test]
async fn themes_of_a_topic_draws_its_pool_near_the_topic() {
    let store = store().await;
    facts_in(&store, &scope(), &TEA).await;
    facts_in(&store, &scope(), &BIKE).await;
    let map = store
        .themes(&themes(Some("green tea every morning"), 2, 3, 10))
        .await
        .unwrap();
    assert_eq!((map.pool, map.total), (3, None));
    let shown: Vec<&str> = map.themes.iter().flat_map(texts).collect();
    assert_eq!(shown.len(), 3);
    assert!(shown.iter().all(|text| text.contains("tea")), "{shown:?}");
}

#[tokio::test]
async fn themes_asks_for_no_more_themes_than_the_pool_holds() {
    let store = store().await;
    facts_in(&store, &scope(), &TEA[..1]).await;
    let map = store.themes(&themes(None, 8, 300, 10)).await.unwrap();
    assert_eq!(map.themes.len(), 1);
    assert_eq!(map.themes[0].size, 1);
}
