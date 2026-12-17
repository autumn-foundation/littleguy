//! The `explore` tool: its parse, its replies, and a call on a store (ADR
//! `explore-the-memory`).

use autumn_harvest_agent::memory::{EditKey, MemoryOp, MemoryStore};
use littleguy_core::embed::HashingEmbedder;
use littleguy_stores::aletheia::RecallKind;

use super::*;

const NOW: i64 = 1_800_000_000_000;

fn scope() -> MemoryScope {
    crate::recall::scope_of("mark")
}

fn view(input: &Value) -> View {
    parse(input, &scope(), NOW).unwrap()
}

#[test]
fn each_view_parses_with_its_defaults() {
    let View::Thread(thread) = view(&json!({"view": "thread", "topic": "Lisbon"})) else {
        panic!("a thread");
    };
    assert_eq!(thread.topic, "Lisbon");
    assert_eq!((thread.depth, thread.limit), (3, 10));
    assert!((thread.threshold - 0.5).abs() < f32::EPSILON);
    assert_eq!(thread.scopes.facts.as_str(), "agent:assistant/mark");
    assert_eq!(
        thread.scopes.episodes.as_str(),
        "agent:assistant/mark:episodes"
    );
    let View::Duplicates(duplicates) = view(&json!({"view": "duplicates"})) else {
        panic!("duplicates");
    };
    assert_eq!(duplicates.topic, None);
    assert!((duplicates.threshold - 0.92).abs() < f32::EPSILON);
    let View::Typical(typical) = view(&json!({"view": "typical", "topic": "tea"})) else {
        panic!("typical");
    };
    assert_eq!((typical.pool, typical.limit), (20, 3));
    let View::Stale(stale) = view(&json!({"view": "stale"})) else {
        panic!("stale");
    };
    assert_eq!((stale.limit, stale.now_ms), (10, NOW));
}

#[test]
fn a_value_out_of_range_is_held_in_it() {
    let View::Thread(thread) = view(&json!({
        "view": "thread", "topic": "tea", "depth": 99, "threshold": 0.01, "limit": 500,
    })) else {
        panic!("a thread");
    };
    assert_eq!((thread.depth, thread.limit), (6, 20));
    assert!((thread.threshold - 0.3).abs() < f32::EPSILON);
    let View::Duplicates(duplicates) =
        view(&json!({"view": "duplicates", "threshold": 1.0, "topic": "tea"}))
    else {
        panic!("duplicates");
    };
    assert!((duplicates.threshold - 0.99).abs() < f32::EPSILON);
    assert_eq!(duplicates.topic.as_deref(), Some("tea"));
    let View::Typical(typical) =
        view(&json!({"view": "typical", "topic": "tea", "pool": 1, "limit": 40}))
    else {
        panic!("typical");
    };
    assert_eq!((typical.pool, typical.limit), (4, 10));
}

#[test]
fn a_bad_call_is_refused() {
    for input in [
        json!({}),
        json!({"view": "everything"}),
        json!({"view": "thread"}),
        json!({"view": "thread", "topic": "   "}),
        json!({"view": "typical"}),
        json!({"view": "stale", "limit": 0}),
        json!({"view": "stale", "limit": "ten"}),
        json!({"view": "thread", "topic": "tea", "threshold": 1.5}),
        json!({"view": "thread", "topic": "tea", "threshold": "high"}),
        json!({"view": "duplicates", "topic": 7}),
        json!({"view": "about"}),
    ] {
        let error = parse(&input, &scope(), NOW).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Tool, "{input}");
    }
}

#[test]
fn the_views_follow_the_build() {
    assert_eq!(
        VIEWS.contains(&"about"),
        cfg!(feature = "entity-graph"),
        "{VIEWS:?}"
    );
    assert_eq!(
        description().contains("`about`"),
        cfg!(feature = "entity-graph")
    );
    assert_eq!(
        VIEWS.contains(&"themes"),
        cfg!(feature = "explore-copy"),
        "{VIEWS:?}"
    );
    assert_eq!(
        description().contains("`themes`"),
        cfg!(feature = "explore-copy")
    );
    assert_eq!(
        schema()["properties"]["count"].is_object(),
        cfg!(feature = "explore-copy")
    );
}

#[cfg(feature = "explore-copy")]
#[test]
fn themes_parses_with_its_defaults_and_holds_each_value_in_range() {
    let View::Themes(themes) = view(&json!({"view": "themes"})) else {
        panic!("themes");
    };
    assert_eq!(themes.topic, None);
    assert_eq!((themes.count, themes.pool, themes.limit), (4, 300, 3));
    assert_eq!(themes.scopes.facts.as_str(), "agent:assistant/mark");
    let View::Themes(themes) = view(&json!({
        "view": "themes", "topic": "tea", "count": 99, "pool": 1, "limit": 500,
    })) else {
        panic!("themes");
    };
    assert_eq!(themes.topic.as_deref(), Some("tea"));
    assert_eq!((themes.count, themes.pool, themes.limit), (8, 10, 10));
    let View::Themes(themes) = view(&json!({"view": "themes", "count": 1, "pool": 9_999})) else {
        panic!("themes");
    };
    assert_eq!((themes.count, themes.pool), (2, 2000));
    for input in [
        json!({"view": "themes", "topic": " "}),
        json!({"view": "themes", "count": "four"}),
        json!({"view": "themes", "pool": 0}),
    ] {
        let error = parse(&input, &scope(), NOW).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Tool, "{input}");
    }
}

#[cfg(feature = "explore-copy")]
#[test]
fn a_themes_reply_names_the_closeness_and_whether_the_pool_was_sampled() {
    use littleguy_stores::aletheia::explore::Theme;
    let map = Map {
        themes: vec![Theme {
            members: vec![hit("tea", 0.97)],
            size: 3,
            more: 2,
        }],
        pool: 3,
        total: Some(40),
    };
    let reply = themes_reply(&map);
    assert_eq!(reply["view"], json!("themes"));
    assert_eq!(reply["themes"][0]["size"], json!(3));
    assert_eq!(reply["themes"][0]["more"], json!(2));
    assert_eq!(reply["themes"][0]["members"][0]["text"], json!("tea"));
    assert!(reply["themes"][0]["members"][0]["closeness"].is_number());
    assert!(reply["themes"][0]["members"][0].get("score").is_none());
    assert_eq!(
        (reply["pool"].clone(), reply["total"].clone()),
        (json!(3), json!(40))
    );
    assert_eq!(reply["sampled"], json!(true));
    let by_topic = themes_reply(&Map { total: None, ..map });
    assert_eq!(by_topic["total"], Value::Null);
    assert_eq!(by_topic["sampled"], json!(false));
}

#[cfg(feature = "entity-graph")]
#[test]
fn about_parses_its_entity_and_topic() {
    let View::About(about) = view(&json!({"view": "about", "entity": "zerg", "topic": "deploys"}))
    else {
        panic!("about");
    };
    assert_eq!(about.entity, "zerg");
    assert_eq!(about.topic.as_deref(), Some("deploys"));
    assert_eq!(about.limit, 10);
}

fn hit(text: &str, score: f32) -> Recalled {
    Recalled {
        kind: RecallKind::Fact,
        text: text.to_owned(),
        block: Some(String::from("memory")),
        name: None,
        score,
        at_ms: NOW,
        current: true,
        undated: false,
        grounding: None,
        via: None,
    }
}

#[test]
fn a_reply_names_each_score_for_what_it_means() {
    let thread = thread_reply(&Threaded {
        seed: Some(hit("seed", 0.9)),
        inside: vec![hit("near", 0.7)],
        edge: vec![hit("far", 0.2)],
        more_inside: 0,
        more_edge: 4,
    });
    assert_eq!(thread["seed"]["score"], json!(0.9));
    assert_eq!(thread["inside"][0]["closeness"], json!(0.7));
    assert!(thread["inside"][0].get("score").is_none());
    assert_eq!(thread["edge"][0]["text"], json!("far"));
    assert_eq!(thread["more_edge"], json!(4));
    let pairs = duplicates_reply(
        &[Pair {
            older: hit("a", 0.95),
            newer: hit("b", 0.95),
            score: 0.95,
        }],
        2,
    );
    assert_eq!(pairs["pairs"][0]["similarity"], json!(0.95));
    assert!(pairs["pairs"][0]["older"].get("score").is_none());
    assert_eq!(pairs["more"], json!(2));
    let shape = typical_reply(&Shape {
        core: vec![hit("core", 0.99)],
        outliers: vec![hit("odd", 0.6)],
        pool: 2,
    });
    assert_eq!(shape["core"][0]["purity"], json!(0.99));
    assert_eq!(shape["outliers"][0]["purity"], json!(0.6));
}

#[test]
fn a_stale_reply_shows_no_survival_with_too_little_data() {
    use littleguy_stores::aletheia::explore::Old;
    let young = stale_reply(&Staleness {
        insufficient_data: true,
        observations: 2,
        current: 2,
        oldest: vec![Old {
            fact: hit("Mark drinks tea", 1.0),
            age_days: 3.04,
            survival: None,
        }],
        ..Staleness::default()
    });
    assert_eq!(young["half_life_days"], Value::Null);
    assert_eq!(young["insufficient_data"], json!(true));
    assert_eq!(young["oldest"][0]["age_days"], json!(3.0));
    assert_eq!(young["oldest"][0]["survival"], Value::Null);
    assert!(young["oldest"][0].get("score").is_none());
    let grown = stale_reply(&Staleness {
        half_life_days: Some(12.345),
        quartiles_days: Some((4.0, 30.06)),
        ..Staleness::default()
    });
    assert_eq!(grown["half_life_days"], json!(12.3));
    assert_eq!(grown["quartiles_days"], json!([4.0, 30.1]));
}

#[cfg(feature = "entity-graph")]
#[test]
fn an_about_reply_names_the_role_and_drops_a_score_with_no_topic() {
    use littleguy_stores::aletheia::explore::AboutRow;
    let known = Known::Entity {
        name: String::from("zerg"),
        rows: vec![AboutRow {
            hit: hit("Page | says | zerg [outside]", 0.0),
            role: Role::Object,
            outside: true,
        }],
        more: false,
    };
    let reply = about_reply(&known, false);
    assert_eq!(reply["entity"], json!("zerg"));
    assert_eq!(reply["rows"][0]["role"], json!("object"));
    assert_eq!(reply["rows"][0]["outside"], json!(true));
    assert!(reply["rows"][0].get("score").is_none());
    assert!(about_reply(&known, true)["rows"][0].get("score").is_some());
    assert_eq!(
        about_reply(&Known::NoEntity, false),
        json!({"view": "about", "outcome": "no_entity"})
    );
}

#[tokio::test]
async fn the_tool_reads_only_and_finds_two_facts_that_say_the_same_thing() {
    let stores = Arc::new(
        AletheiaStores::open_in_memory(Arc::new(HashingEmbedder::default()), 0)
            .await
            .unwrap(),
    );
    for (n, text) in [
        "Mark drinks green tea every morning",
        "every morning Mark drinks green tea",
        "Mark runs along the river on Sundays",
    ]
    .into_iter()
    .enumerate()
    {
        stores
            .apply(
                &scope(),
                MemoryOp::Add {
                    block: "memory".into(),
                    text: text.into(),
                },
                &EditKey::new(format!("k{n}")),
            )
            .await
            .unwrap();
    }
    let tool = tool(&stores, "mark", None);
    assert_eq!(tool.name(), "explore");
    assert_eq!(tool.effect(), ToolEffect::ReadOnly);
    assert!(
        tool.labels()
            .iter()
            .any(|label| label == labels::UNTRUSTED_INPUT)
    );
    let reply = run(&stores, &view(&json!({"view": "duplicates"})))
        .await
        .unwrap();
    assert_eq!(reply["pairs"].as_array().map(Vec::len), Some(1), "{reply}");
    assert_eq!(
        reply["pairs"][0]["older"]["text"],
        json!("Mark drinks green tea every morning")
    );
    let shape = run(
        &stores,
        &view(&json!({"view": "typical", "topic": "green tea", "pool": 4})),
    )
    .await
    .unwrap();
    // The river shares no meaning with green tea, so it is not in the pool.
    assert_eq!(shape["pool"], json!(2), "{shape}");
    let stale = run(&stores, &view(&json!({"view": "stale"})))
        .await
        .unwrap();
    assert_eq!(stale["observations"], json!(3));
    assert_eq!(stale["insufficient_data"], json!(true));
    #[cfg(feature = "explore-copy")]
    {
        let themes = run(&stores, &view(&json!({"view": "themes", "count": 2})))
            .await
            .unwrap();
        assert_eq!(themes["pool"], json!(3), "{themes}");
        assert_eq!(themes["total"], json!(3), "{themes}");
        assert_eq!(themes["sampled"], json!(false), "{themes}");
        let sizes: u64 = themes["themes"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|theme| theme["size"].as_u64())
            .sum();
        assert_eq!(sizes, 3, "{themes}");
    }
}
