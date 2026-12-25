//! The `explore` tool: its parse, its replies, and a call on a store (ADR
//! `explore-the-memory`).

use autumn_harvest_agent::memory::{EditKey, MemoryOp, MemoryStore};
use littleguy_core::embed::HashingEmbedder;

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
fn a_whole_number_can_come_as_a_float() {
    let View::Thread(thread) =
        view(&json!({"view": "thread", "topic": "tea", "limit": 2.0, "depth": 4.0}))
    else {
        panic!("thread");
    };
    assert_eq!((thread.limit, thread.depth), (2, 4));
    let half = json!({"view": "thread", "topic": "tea", "limit": 2.5});
    let refused = parse(&half, &scope(), NOW).unwrap_err();
    assert!(refused.message().contains("whole number"), "{refused}");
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
        json!({"view": "audit", "threshold": "low"}),
        json!({"view": "audit", "threshold": -0.1}),
        json!({"view": "audit", "limit": 0}),
    ] {
        let error = parse(&input, &scope(), NOW).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Tool, "{input}");
    }
}

#[test]
fn the_views_follow_the_build() {
    assert!(VIEWS.contains(&"audit"), "{VIEWS:?}");
    assert!(description().contains("`audit`"));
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
        VIEWS.contains(&"drift"),
        cfg!(feature = "explore-history"),
        "{VIEWS:?}"
    );
    assert_eq!(
        description().contains("`drift`"),
        cfg!(feature = "explore-history")
    );
    assert_eq!(
        schema()["properties"]["buckets"].is_object(),
        cfg!(feature = "explore-history")
    );
    let history = cfg!(feature = "explore-history");
    assert_eq!(VIEWS.contains(&"changes"), history, "{VIEWS:?}");
    assert_eq!(description().contains("`changes`"), history);
    for key in ["since", "until"] {
        assert_eq!(schema()["properties"][key].is_object(), history, "{key}");
    }
    let pool = schema()["properties"]["pool"]["description"].to_string();
    assert_eq!(pool.contains("`drift`"), cfg!(feature = "explore-history"));
    let topic = schema()["properties"]["topic"]["description"].to_string();
    assert_eq!(topic.contains("`drift`"), cfg!(feature = "explore-history"));
    let related = cfg!(all(feature = "explore-copy", feature = "entity-graph"));
    assert_eq!(VIEWS.contains(&"unlinked"), related, "{VIEWS:?}");
    assert_eq!(description().contains("`unlinked`"), related);
    let threshold = schema()["properties"]["threshold"]["description"].to_string();
    assert_eq!(threshold.contains("`unlinked`"), related);
    assert_eq!(VIEWS.contains(&"related"), related, "{VIEWS:?}");
    assert_eq!(description().contains("`related`"), related);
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

/// Issue 507: each view flags a fact of outside text, as `about` does.
#[test]
fn a_row_of_outside_text_says_so_in_every_view() {
    let reply = thread_reply(&Threaded {
        seed: Some(hit("clean", 0.9)),
        inside: vec![hit("garden | has | ivy [outside]", 0.7)],
        edge: vec![hit("garden | has | ivy [outside] [episodes: e1]", 0.2)],
        more_inside: 0,
        more_edge: 0,
    });
    assert!(reply["seed"].get("outside").is_none());
    assert_eq!(reply["inside"][0]["outside"], json!(true));
    assert_eq!(reply["edge"][0]["outside"], json!(true));
    let shape = typical_reply(&Shape {
        core: vec![hit("garden | has | ivy [outside]", 0.7)],
        outliers: vec![Recalled {
            kind: RecallKind::Episode,
            ..hit("a chat that quotes [outside]", 0.2)
        }],
        pool: 2,
    });
    assert_eq!(shape["core"][0]["outside"], json!(true));
    // Only a fact carries the tag. The words of an episode are its own.
    assert!(shape["outliers"][0].get("outside").is_none());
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
        &Blocks::new(),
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
    assert_eq!(
        reply["pairs"][0]["suggest"],
        json!({"action": "remove", "block": "memory", "old": "Mark drinks green tea every morning"})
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

#[test]
fn audit_parses_no_threshold_by_default_and_holds_one_in_range() {
    let View::Audit(audit) = view(&json!({"view": "audit"})) else {
        panic!("audit");
    };
    assert_eq!((audit.threshold, audit.limit), (None, 10));
    assert_eq!(audit.scopes.facts.as_str(), "agent:assistant/mark");
    assert_eq!(
        audit.scopes.research.as_str(),
        "agent:assistant/mark:research"
    );
    for (asked, held) in [(0.65, 0.65), (0.99, 0.9), (0.0, 0.2)] {
        let View::Audit(audit) = view(&json!({"view": "audit", "threshold": asked, "limit": 99}))
        else {
            panic!("audit");
        };
        assert!(
            audit
                .threshold
                .is_some_and(|t| (t - held).abs() < f32::EPSILON),
            "{asked}: {:?}",
            audit.threshold
        );
        assert_eq!(audit.limit, 20);
    }
}

fn in_block(text: &str, block: &str, at_ms: i64) -> Recalled {
    Recalled {
        block: Some(block.to_owned()),
        at_ms,
        ..hit(text, 0.95)
    }
}

#[test]
fn a_duplicate_suggests_to_drop_the_outside_text_else_the_older() {
    let pair = |older: Recalled, newer: Recalled| Pair {
        older,
        newer,
        score: 0.95,
    };
    let remove = |block: &str, old: &str| MemoryOp::Remove {
        block: block.to_owned(),
        old: old.to_owned(),
    };
    let own = "Mark drinks tea";
    let page = littleguy_core::held::with_tag("Mark drinks tea daily");
    let none = Blocks::new();
    let duplicate_suggest = |pair: &Pair| duplicate_suggest(pair, &none);
    let plain = pair(
        in_block(own, "memory", 1),
        in_block("Mark drinks tea!", "user", 2),
    );
    assert_eq!(
        duplicate_suggest(&plain),
        (Some(remove("memory", own)), WHY_OLDER)
    );
    let newer_outside = pair(in_block(own, "memory", 1), in_block(&page, "memory", 2));
    assert_eq!(
        duplicate_suggest(&newer_outside),
        (Some(remove("memory", &page)), WHY_OUTSIDE)
    );
    let older_outside = pair(in_block(&page, "user", 1), in_block(own, "memory", 2));
    assert_eq!(
        duplicate_suggest(&older_outside),
        (Some(remove("user", &page)), WHY_OUTSIDE)
    );
    let both = pair(
        in_block(&page, "memory", 1),
        in_block(
            &littleguy_core::held::with_tag("Mark drinks tea at noon"),
            "memory",
            2,
        ),
    );
    assert_eq!(duplicate_suggest(&both).1, WHY_OLDER);
    // A remove finds an entry by a part of its text. The older text is
    // part of the newer, so its remove would match both.
    let inside = pair(
        in_block(own, "memory", 1),
        in_block("Mark drinks tea.", "memory", 2),
    );
    assert_eq!(duplicate_suggest(&inside), (None, WHY_INSIDE));
    // In two blocks, the remove of one block finds one entry.
    let apart = pair(
        in_block(own, "user", 1),
        in_block("Mark drinks tea.", "memory", 2),
    );
    assert_eq!(
        duplicate_suggest(&apart),
        (Some(remove("user", own)), WHY_OLDER)
    );
    let unguarded = pair(in_block(own, "persona", 1), in_block(own, "memory", 2));
    assert_eq!(duplicate_suggest(&unguarded), (None, WHY_UNGUARDED));
    let reply = duplicates_reply(&[unguarded], 0, &none);
    assert_eq!(reply["pairs"][0]["suggest"], Value::Null);
    assert_eq!(reply["pairs"][0]["why"], json!(WHY_UNGUARDED));
}

#[test]
fn a_duplicate_removal_must_name_one_entry_of_its_whole_block() {
    let older = in_block("Mark drinks tea", "memory", 1);
    let pair = Pair {
        older: older.clone(),
        newer: in_block("every day Mark has some tea", "memory", 2),
        score: 0.95,
    };
    let blocks = |entries: &[&str]| -> Blocks {
        [(
            String::from("memory"),
            entries.iter().map(|entry| (*entry).to_owned()).collect(),
        )]
        .into()
    };
    let remove = MemoryOp::Remove {
        block: String::from("memory"),
        old: older.text.clone(),
    };
    let alone = blocks(&[&older.text, "every day Mark has some tea"]);
    assert_eq!(duplicate_suggest(&pair, &alone), (Some(remove), WHY_OLDER));
    // A third entry, outside the pair, holds the text too.
    let third = blocks(&[
        &older.text,
        "every day Mark has some tea",
        "Mark drinks tea with honey",
    ]);
    assert_eq!(duplicate_suggest(&pair, &third), (None, WHY_INSIDE));
    let reply = duplicates_reply(&[pair], 0, &third);
    assert_eq!(reply["pairs"][0]["suggest"], Value::Null);
    assert_eq!(reply["pairs"][0]["why"], json!(WHY_INSIDE));
}

#[test]
fn an_audit_reply_names_the_edge_the_edit_and_the_fact_that_stands_now() {
    use littleguy_stores::aletheia::explore::Flag;
    let ended = littleguy_core::held::with_tag("Mark climbs in Lyon");
    let flag = Flag {
        edge: Checked::Ends,
        from: hit("the build deploys on Friday", 0.1234),
        to: Recalled {
            current: false,
            ..hit(&ended, 0.1234)
        },
        by: Some(hit("the build deploys on Monday", 0.0)),
        similarity: 0.1234,
        threshold: 0.5,
        origin: None,
        suggest: Some(MemoryOp::Add {
            block: String::from("memory"),
            text: ended.clone(),
        }),
        why: "a reason",
    };
    let replaced = Flag {
        edge: Checked::Replaces,
        by: None,
        origin: Some(Origin::Pass),
        suggest: None,
        ..flag.clone()
    };
    let disputed = Flag {
        edge: Checked::Contradicts,
        by: None,
        suggest: None,
        to: hit("a finding", 0.1),
        ..flag.clone()
    };
    let reply = audit_reply(&Audited {
        flags: vec![flag, replaced, disputed],
        more: 3,
        checked: 9,
        unchecked: 1,
    });
    assert_eq!(
        (&reply["more"], &reply["checked"], &reply["unchecked"]),
        (&json!(3), &json!(9), &json!(1))
    );
    let rows = reply["flags"].as_array().unwrap();
    assert_eq!(rows[0]["edge"], json!("ends"));
    assert_eq!(rows[0]["similarity"], json!(0.123));
    assert_eq!(rows[0]["at_least"], json!(0.5));
    assert!(rows[0]["from"].get("score").is_none());
    assert_eq!(rows[0]["to"]["current"], json!(false));
    assert_eq!(rows[0]["to"]["outside"], json!(true));
    assert_eq!(rows[0]["by"]["text"], json!("the build deploys on Monday"));
    assert!(rows[0].get("origin").is_none());
    assert_eq!(
        rows[0]["suggest"],
        json!({"action": "add", "block": "memory", "text": ended})
    );
    assert_eq!(rows[0]["why"], json!("a reason"));
    assert_eq!(rows[1]["edge"], json!("replaces"));
    assert_eq!(rows[1]["origin"], json!("pass"));
    assert_eq!(rows[1]["suggest"], Value::Null);
    assert!(rows[1].get("by").is_none());
    assert_eq!(rows[2]["edge"], json!("contradicts"));
    assert!(rows[2]["to"].get("outside").is_none());
}

#[tokio::test]
async fn an_audit_suggestion_sent_back_through_the_memory_fixes_its_flag() {
    let stores = Arc::new(
        AletheiaStores::open_in_memory(Arc::new(HashingEmbedder::default()), 0)
            .await
            .unwrap(),
    );
    let gym = "Mark goes to the climbing gym in Lyon on Tuesday evenings";
    let deploy = "the release server deploys new builds every Friday at noon";
    let send = |input: Value, key: &str| {
        let stores = Arc::clone(&stores);
        let key = EditKey::new(key);
        async move {
            let op: MemoryOp = serde_json::from_value(input).unwrap();
            stores.apply(&scope(), op, &key).await.unwrap();
        }
    };
    send(
        json!({"action": "add", "block": "memory", "text": gym}),
        "a1",
    )
    .await;
    send(
        json!({"action": "add", "block": "memory", "text": deploy}),
        "a2",
    )
    .await;
    let node = stores
        .live_fact(&scope(), "memory", gym)
        .await
        .unwrap()
        .unwrap();
    send(
        json!({"action": "remove", "block": "memory", "old": gym}),
        "r1",
    )
    .await;
    assert!(
        stores
            .link_end(node, &scope(), "memory", deploy)
            .await
            .unwrap()
    );
    let reply = run(&stores, &view(&json!({"view": "audit"})))
        .await
        .unwrap();
    assert_eq!(reply["checked"], json!(1), "{reply}");
    assert_eq!(reply["flags"][0]["edge"], json!("ends"), "{reply}");
    assert_eq!(reply["flags"][0]["to"]["text"], json!(gym));
    let suggest = reply["flags"][0]["suggest"].clone();
    assert_eq!(
        suggest,
        json!({"action": "add", "block": "memory", "text": gym})
    );
    send(suggest, "fix").await;
    let blocks = MemoryStore::load(&*stores, &scope()).await.unwrap();
    assert!(
        blocks
            .iter()
            .any(|block| block.entries.iter().any(|entry| entry == gym)),
        "{blocks:?}"
    );
    let after = run(&stores, &view(&json!({"view": "audit"})))
        .await
        .unwrap();
    assert_eq!(after["flags"], json!([]), "{after}");
}

#[cfg(all(feature = "explore-copy", feature = "entity-graph"))]
#[test]
fn related_parses_its_entity_and_refuses_none() {
    let View::Related(related) = view(&json!({"view": "related", "entity": "zerg", "limit": 99}))
    else {
        panic!("related");
    };
    assert_eq!((related.entity.as_str(), related.limit), ("zerg", 20));
    assert_eq!(related.scopes.facts.as_str(), "agent:assistant/mark");
    for input in [
        json!({"view": "related"}),
        json!({"view": "related", "entity": " "}),
    ] {
        let error = parse(&input, &scope(), NOW).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Tool, "{input}");
    }
}

#[cfg(all(feature = "explore-copy", feature = "entity-graph"))]
#[test]
fn a_related_reply_names_each_row_and_the_hubs() {
    use littleguy_stores::aletheia::explore::RelatedRow;
    let reply = related_reply(&Relation::Entity {
        name: String::from("alice"),
        rows: vec![RelatedRow {
            name: String::from("carol"),
            strength: 2.353_45,
            shared: 2,
            via: vec![String::from("dave"), String::from("bob")],
            bridges: vec![hit("alice | knows | dave", 0.0)],
        }],
        more: true,
        linked: 2,
        hubs: vec![String::from("mark")],
        hub_count: 1,
    });
    assert_eq!(reply["entity"], json!("alice"));
    let row = &reply["rows"][0];
    assert_eq!(row["entity"], json!("carol"));
    assert_eq!(row["strength"], json!(2.353));
    assert_eq!(row["via"], json!(["dave", "bob"]));
    assert_eq!(row["bridges"][0]["text"], json!("alice | knows | dave"));
    assert!(row["bridges"][0].get("score").is_none());
    assert_eq!(
        (
            &reply["more"],
            &reply["linked"],
            &reply["hubs"],
            &reply["hub_count"]
        ),
        (&json!(true), &json!(2), &json!(["mark"]), &json!(1))
    );
    assert_eq!(
        related_reply(&Relation::NoEntity),
        json!({"view": "related", "outcome": "no_entity"})
    );
}

#[cfg(all(feature = "explore-copy", feature = "entity-graph"))]
#[tokio::test]
async fn the_tool_finds_an_entity_related_through_shared_neighbours() {
    let stores = Arc::new(
        AletheiaStores::open_in_memory(Arc::new(HashingEmbedder::default()), 0)
            .await
            .unwrap(),
    );
    for (n, text) in [
        "alice | works with | bob",
        "bob | works with | carol",
        "alice | knows | dave",
    ]
    .into_iter()
    .enumerate()
    {
        let op = MemoryOp::Add {
            block: "memory".into(),
            text: text.into(),
        };
        stores
            .apply(&scope(), op, &EditKey::new(format!("k{n}")))
            .await
            .unwrap();
    }
    let reply = run(
        &stores,
        &view(&json!({"view": "related", "entity": "alice"})),
    )
    .await
    .unwrap();
    assert_eq!(reply["rows"].as_array().map(Vec::len), Some(1), "{reply}");
    assert_eq!(reply["rows"][0]["entity"], json!("carol"));
    assert_eq!(reply["rows"][0]["via"], json!(["bob"]));
    assert_eq!(reply["linked"], json!(2));
    let none = run(
        &stores,
        &view(&json!({"view": "related", "entity": "zerg"})),
    )
    .await
    .unwrap();
    assert_eq!(none["outcome"], json!("no_entity"));
}

#[cfg(feature = "explore-history")]
#[test]
fn drift_parses_with_its_defaults_and_holds_each_value_in_range() {
    let View::Drift(drift) = view(&json!({"view": "drift", "topic": "the garden"})) else {
        panic!("drift");
    };
    assert_eq!(drift.topic, "the garden");
    assert_eq!(
        (drift.buckets, drift.pool, drift.limit, drift.now_ms),
        (6, 200, 3, NOW)
    );
    assert!((drift.threshold - 0.1).abs() < f32::EPSILON);
    let View::Drift(held) = view(&json!({
        "view": "drift", "topic": "tea", "buckets": 99, "pool": 1, "limit": 50, "threshold": 0.0,
    })) else {
        panic!("drift");
    };
    assert_eq!((held.buckets, held.pool, held.limit), (12, 10, 10));
    assert!((held.threshold - 0.01).abs() < f32::EPSILON);
    for input in [
        json!({"view": "drift"}),
        json!({"view": "drift", "topic": "tea", "buckets": 0}),
        json!({"view": "drift", "topic": "tea", "threshold": 2}),
    ] {
        let error = parse(&input, &scope(), NOW).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Tool, "{input}");
    }
}

#[cfg(feature = "explore-history")]
#[test]
fn a_drift_reply_rounds_each_distance_and_dates_each_bucket() {
    use littleguy_stores::aletheia::explore::{Bucket, Jump};
    let reply = drift_reply(&Drifted {
        from_ms: Some(NOW - 1_000),
        to_ms: NOW,
        pool: 8,
        undated: 1,
        outside: 3,
        waiting: 2,
        insufficient: false,
        buckets: vec![
            Bucket {
                end_ms: NOW - 500,
                held: 4,
                entered: 4,
                left: 0,
                step: None,
                centred: true,
            },
            Bucket {
                end_ms: NOW,
                held: 4,
                entered: 4,
                left: 4,
                step: Some(0.612_34),
                centred: true,
            },
        ],
        net: Some(0.612_34),
        reach: Some(1.106_6),
        path: Some(1.106_6),
        divergence: Some(0.2),
        jumps: vec![Jump {
            end_ms: NOW,
            distance: 0.612_34,
            rows: vec![hit("the garden robot reads its sensors", 0.9)],
            more: 1,
        }],
    });
    assert_eq!(reply["view"], json!("drift"));
    assert_eq!(
        (&reply["pool"], &reply["undated"], &reply["waiting"]),
        (&json!(8), &json!(1), &json!(2))
    );
    assert_eq!(reply["outside"], json!(3));
    assert_eq!(reply["buckets"][0]["step"], Value::Null);
    assert_eq!(reply["buckets"][1]["step"], json!(0.612));
    assert_eq!(reply["buckets"][1]["left"], json!(4));
    assert!(
        reply["buckets"][1]["end"]
            .as_str()
            .is_some_and(|end| end.ends_with('Z'))
    );
    assert_eq!(reply["net"], json!(0.612));
    assert_eq!(reply["reach"], json!(1.107));
    assert_eq!(reply["path"], json!(1.107));
    assert_eq!(reply["jumps"][0]["distance"], json!(0.612));
    assert_eq!(
        reply["jumps"][0]["facts"][0]["text"],
        json!("the garden robot reads its sensors")
    );
    assert!(reply["jumps"][0]["facts"][0].get("score").is_none());
    assert_eq!(reply["jumps"][0]["more"], json!(1));
}

#[cfg(feature = "explore-history")]
#[tokio::test]
async fn the_tool_says_when_a_topic_holds_too_little_to_follow() {
    let stores = Arc::new(
        AletheiaStores::open_in_memory(Arc::new(HashingEmbedder::default()), 0)
            .await
            .unwrap(),
    );
    let op = MemoryOp::Add {
        block: "memory".into(),
        text: "the garden grows tomatoes".into(),
    };
    stores
        .apply(&scope(), op, &EditKey::new("k1"))
        .await
        .unwrap();
    let reply = run(
        &stores,
        &parse(
            &json!({"view": "drift", "topic": "garden", "buckets": 2}),
            &scope(),
            now_ms() + 60_000,
        )
        .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(reply["insufficient"], json!(true), "{reply}");
    assert_eq!(reply["pool"], json!(1));
    assert_eq!(reply["jumps"], json!([]));
}

#[cfg(all(feature = "explore-copy", feature = "entity-graph"))]
#[test]
fn unlinked_parses_with_its_defaults_and_holds_each_value_in_range() {
    let View::Unlinked(found) = view(&json!({"view": "unlinked"})) else {
        panic!("unlinked");
    };
    assert_eq!((found.pool, found.limit), (200, 10));
    assert!((found.threshold - 0.75).abs() < f32::EPSILON);
    let View::Unlinked(held) =
        view(&json!({"view": "unlinked", "threshold": 0.1, "pool": 9_999, "limit": 99}))
    else {
        panic!("unlinked");
    };
    assert_eq!((held.pool, held.limit), (500, 20));
    assert!((held.threshold - 0.5).abs() < f32::EPSILON);
    for input in [
        json!({"view": "unlinked", "threshold": "close"}),
        json!({"view": "unlinked", "pool": 0}),
    ] {
        let error = parse(&input, &scope(), NOW).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Tool, "{input}");
    }
}

#[cfg(all(feature = "explore-copy", feature = "entity-graph"))]
#[test]
fn an_unlinked_reply_names_both_memories_and_what_it_left_out() {
    use littleguy_stores::aletheia::explore::Gap;
    let reply = unlinked_reply(&Gaps {
        pairs: vec![Gap {
            newer: hit("bob | grows | ripe tomatoes", 0.81),
            older: hit("alice | grows | red tomatoes", 0.81),
            similarity: 0.812_34,
        }],
        more: 2,
        duplicates: 1,
        untied: 3,
        hubs: vec![String::from("mark")],
        hub_count: 2,
        pool: 40,
    });
    assert_eq!(reply["view"], json!("unlinked"));
    let pair = &reply["pairs"][0];
    assert_eq!(pair["similarity"], json!(0.812));
    assert_eq!(pair["newer"]["text"], json!("bob | grows | ripe tomatoes"));
    assert!(pair["older"].get("score").is_none());
    assert_eq!(
        (
            &reply["more"],
            &reply["duplicates"],
            &reply["untied"],
            &reply["hub_count"]
        ),
        (&json!(2), &json!(1), &json!(3), &json!(2))
    );
    assert_eq!(reply["hubs"], json!(["mark"]));
}

#[cfg(all(feature = "explore-copy", feature = "entity-graph"))]
#[tokio::test]
async fn the_tool_finds_two_close_memories_that_nothing_ties() {
    let stores = Arc::new(
        AletheiaStores::open_in_memory(Arc::new(HashingEmbedder::default()), 0)
            .await
            .unwrap(),
    );
    for (n, text) in [
        "alice | grows | red tomatoes in the warm greenhouse",
        "bob | grows | ripe tomatoes in the warm greenhouse",
    ]
    .into_iter()
    .enumerate()
    {
        let op = MemoryOp::Add {
            block: "memory".into(),
            text: text.into(),
        };
        stores
            .apply(&scope(), op, &EditKey::new(format!("k{n}")))
            .await
            .unwrap();
    }
    let reply = run(
        &stores,
        &view(&json!({"view": "unlinked", "threshold": 0.5})),
    )
    .await
    .unwrap();
    assert_eq!(reply["pairs"].as_array().map(Vec::len), Some(1), "{reply}");
    assert_eq!(reply["pool"], json!(2));
}

/// Long enough that two edits never share a millisecond.
#[cfg(feature = "explore-history")]
async fn pause() {
    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
}

/// `ms` as the tool takes a time.
#[cfg(feature = "explore-history")]
fn stamp(ms: i64) -> String {
    jiff::Timestamp::from_millisecond(ms).unwrap().to_string()
}

#[cfg(feature = "explore-history")]
#[tokio::test]
async fn the_tool_says_what_changed_in_the_memory_since_a_time() {
    let stores = Arc::new(
        AletheiaStores::open_in_memory(Arc::new(HashingEmbedder::default()), 0)
            .await
            .unwrap(),
    );
    let add = |text: &str| MemoryOp::Add {
        block: "memory".into(),
        text: text.into(),
    };
    let edits = [
        add("the dentist is Dr Silva"),
        add("the car is blue"),
        add("the cat likes tuna"),
    ];
    for (n, op) in edits.into_iter().enumerate() {
        let key = EditKey::new(format!("before:{n}"));
        stores.apply(&scope(), op, &key).await.unwrap();
    }
    pause().await;
    let since = stamp(now_ms());
    pause().await;
    let edits = [
        MemoryOp::Replace {
            block: "memory".into(),
            old: "the dentist is Dr Silva".into(),
            text: "the dentist is Dr Costa".into(),
        },
        MemoryOp::Remove {
            block: "memory".into(),
            old: "the car is blue".into(),
        },
        add("the garden has a robot"),
    ];
    for (n, op) in edits.into_iter().enumerate() {
        let key = EditKey::new(format!("after:{n}"));
        stores.apply(&scope(), op, &key).await.unwrap();
    }
    pause().await;
    let input = json!({"view": "changes", "since": since});
    let view = parse(&input, &scope(), now_ms()).unwrap();
    let reply = run(&stores, &view).await.unwrap();
    assert_eq!(reply["view"], json!("changes"), "{reply}");
    assert_eq!(
        (&reply["held_since"], &reply["held_until"]),
        (&json!(3), &json!(3))
    );
    let texts = |list: &str| -> Vec<String> {
        reply[list]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["text"].as_str().unwrap_or_default().to_owned())
            .collect()
    };
    assert_eq!(texts("added"), ["the garden has a robot"], "{reply}");
    assert_eq!(texts("ended"), ["the car is blue"], "{reply}");
    let changed = &reply["changed"]["rows"][0];
    assert_eq!(changed["from"]["text"], json!("the dentist is Dr Silva"));
    assert_eq!(changed["to"]["text"], json!("the dentist is Dr Costa"));
}

#[cfg(feature = "explore-history")]
#[test]
fn changes_takes_a_time_or_a_whole_day_and_the_last_week_by_default() {
    const DAY: i64 = 86_400_000;
    let span = |input: Value| {
        let View::Changes(changes) = view(&input) else {
            panic!("changes");
        };
        (changes.since_ms, changes.until_ms)
    };
    let ms = |text: &str| text.parse::<jiff::Timestamp>().unwrap().as_millisecond();
    assert_eq!(span(json!({"view": "changes"})), (NOW - 7 * DAY, NOW));
    // NOW is 2027-01-15T08:00:00Z.
    assert_eq!(
        span(json!({"view": "changes", "since": "2026-12-01", "until": "2026-12-01"})),
        (ms("2026-12-01T00:00:00Z"), ms("2026-12-02T00:00:00Z") - 1)
    );
    assert_eq!(
        span(json!({"view": "changes", "since": "2027-01-15T07:00:00Z", "until": " Now "})),
        (NOW - DAY / 24, NOW)
    );
    let until = "2026-12-20T00:00:00Z";
    assert_eq!(
        span(json!({"view": "changes", "until": until})),
        (ms(until) - 7 * DAY, ms(until)),
        "the week before `until`"
    );
    assert_eq!(
        span(json!({"view": "changes", "until": "2030-01-01"})).1,
        NOW,
        "never later than now"
    );
    for (input, names) in [
        (json!({"view": "changes", "since": "last week"}), "`since`"),
        (json!({"view": "changes", "until": "soon"}), "`until`"),
        (json!({"view": "changes", "since": 5}), "`since`"),
        // A time with no zone is not a whole day.
        (
            json!({"view": "changes", "since": "2026-12-01T09:00"}),
            "`since`",
        ),
        (
            json!({"view": "changes", "until": "2026-12-01T09:00:00"}),
            "`until`",
        ),
        (json!({"view": "changes", "since": "2028-01-01"}), "`since`"),
        (
            json!({"view": "changes", "since": "2026-12-02", "until": "2026-12-01"}),
            "`since`",
        ),
    ] {
        let error = parse(&input, &scope(), NOW).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Tool, "{input}");
        assert!(error.to_string().contains(names), "{input}: {error}");
    }
}

#[cfg(feature = "explore-history")]
#[test]
fn a_changes_reply_dates_what_ended_and_names_what_ended_it() {
    use littleguy_stores::aletheia::explore::Ended;
    let View::Changes(asked) = view(&json!({"view": "changes"})) else {
        panic!("changes");
    };
    let ended = |by: Option<&str>| Ended {
        entry: hit("Ana lives in Lisbon", 1.0),
        ended_ms: NOW - 1_000,
        ended_by: by.map(str::to_owned),
    };
    let reply = changes_reply(
        &asked,
        &Diff {
            held_since: 2,
            passed: 1,
            ended: Listed {
                rows: vec![ended(Some("Ana moved to Porto")), ended(None)],
                more: 3,
            },
            added: Listed {
                rows: vec![hit("garden | has | ivy [outside]", 1.0)],
                more: 0,
            },
            ..Diff::default()
        },
    );
    assert_eq!(reply["until"], json!("2027-01-15T08:00:00Z"));
    assert_eq!(reply["ended"]["more"], json!(3));
    let rows = &reply["ended"]["rows"];
    assert_eq!(rows[0]["ended"], json!("2027-01-15T07:59:59Z"));
    assert_eq!(rows[0]["ended_by"], json!("Ana moved to Porto"));
    assert!(rows[1].get("ended_by").is_none());
    assert!(rows[0].get("score").is_none(), "a change has no score");
    assert!(rows[0].get("outside").is_none());
    assert_eq!(reply["added"]["rows"][0]["outside"], json!(true));
    assert_eq!(reply["changed"], json!({"rows": [], "more": 0}));
}
