//! The `changes` view: what came, went and changed between two times.

use std::time::Duration;

use autumn_harvest_agent::memory::{EditKey, MemoryOp, MemoryScope, MemoryStore};
use littleguy_core::held::with_tag;

use super::super::super::mirror::{Mirrored, NoteChange};
use super::super::super::now_ms;
use super::super::super::tests::{add, recall, remove, replace, scope, store};
use super::*;

/// Applies each edit of `edits`, one call each.
async fn edit(store: &AletheiaStores, edits: Vec<MemoryOp>) {
    for op in edits {
        let key = EditKey::new(format!("{op:?}:{}", now_ms()));
        store.apply(&scope(), op, &key).await.unwrap();
        tokio::time::sleep(Duration::from_millis(3)).await;
    }
}

/// The time now, with no edit in the same millisecond on either side.
async fn mark() -> i64 {
    tokio::time::sleep(Duration::from_millis(5)).await;
    let now = now_ms();
    tokio::time::sleep(Duration::from_millis(5)).await;
    now
}

fn between(since_ms: i64, until_ms: i64) -> Changes {
    Changes {
        scopes: recall("", Vec::new()),
        since_ms,
        until_ms,
        limit: 10,
    }
}

fn added(diff: &Diff) -> Vec<&str> {
    diff.added
        .rows
        .iter()
        .map(|hit| hit.text.as_str())
        .collect()
}

fn ended(diff: &Diff) -> Vec<&str> {
    diff.ended
        .rows
        .iter()
        .map(|row| row.entry.text.as_str())
        .collect()
}

fn changed(diff: &Diff) -> Vec<(&str, &str)> {
    diff.changed
        .rows
        .iter()
        .map(|row| (row.from.text.as_str(), row.to.text.as_str()))
        .collect()
}

#[tokio::test]
async fn an_entry_comes_goes_or_changes_and_the_counts_add_up() {
    let store = store().await;
    edit(
        &store,
        vec![
            add("the dentist is Dr Silva"),
            add("the car is blue"),
            add("the cat likes tuna"),
            add("the bike is green"),
        ],
    )
    .await;
    let since = mark().await;
    edit(
        &store,
        vec![
            replace("the dentist is Dr Silva", "the dentist is Dr Costa"),
            remove("the car is blue"),
            remove("the bike is green"),
            add("the garden has a robot"),
        ],
    )
    .await;
    let until = mark().await;
    // An edit after the second time does not show.
    edit(
        &store,
        vec![add("the roof leaks"), remove("the garden has")],
    )
    .await;
    let diff = store.changes(&between(since, until)).await.unwrap();
    assert_eq!(added(&diff), ["the garden has a robot"]);
    assert_eq!(
        ended(&diff),
        ["the bike is green", "the car is blue"],
        "the newest first"
    );
    assert_eq!(
        changed(&diff),
        [("the dentist is Dr Silva", "the dentist is Dr Costa")]
    );
    assert_eq!((diff.held_since, diff.held_until, diff.passed), (4, 3, 0));
    assert!(
        diff.ended
            .rows
            .iter()
            .all(|row| { !row.entry.current && row.ended_ms > since && row.ended_ms <= until })
    );
    // The robot went since, and its row says so.
    assert!(!diff.added.rows[0].current);
    assert!(diff.changed.rows[0].to.current);
}

#[tokio::test]
async fn a_chain_of_versions_is_one_change_from_the_first_to_the_last() {
    let store = store().await;
    edit(&store, vec![add("the dentist is Dr Silva")]).await;
    let since = mark().await;
    edit(
        &store,
        vec![
            replace("Dr Silva", "the dentist is Dr Costa"),
            replace("Dr Costa", "the dentist is Dr Reis"),
            add("a fact of one minute"),
            remove("a fact of one minute"),
        ],
    )
    .await;
    let diff = store.changes(&between(since, mark().await)).await.unwrap();
    assert_eq!(
        changed(&diff),
        [("the dentist is Dr Silva", "the dentist is Dr Reis")]
    );
    assert_eq!((added(&diff).len(), ended(&diff).len()), (0, 0));
    assert_eq!(diff.passed, 2, "Dr Costa and the fact of one minute");
    assert_eq!((diff.held_since, diff.held_until), (1, 1));
}

#[tokio::test]
async fn an_entry_that_came_back_or_got_a_new_date_is_no_change() {
    let store = store().await;
    edit(
        &store,
        vec![add("tea is green (2026-12-01)"), add("the car is blue")],
    )
    .await;
    let since = mark().await;
    edit(
        &store,
        vec![
            replace("tea is green", "tea is green (2026-12-20)"),
            remove("the car is blue"),
            add("the car is blue"),
        ],
    )
    .await;
    let until = mark().await;
    let diff = store.changes(&between(since, until)).await.unwrap();
    assert_eq!(added(&diff), Vec::<&str>::new());
    assert_eq!(ended(&diff), Vec::<&str>::new());
    assert_eq!(changed(&diff), Vec::new());
    assert_eq!((diff.held_since, diff.held_until), (2, 2));
    // The outside tag is a change: it says who wrote the fact.
    let tagged = with_tag("the car is blue");
    edit(&store, vec![replace("the car is blue", &tagged)]).await;
    let diff = store.changes(&between(until, mark().await)).await.unwrap();
    assert_eq!(changed(&diff), [("the car is blue", tagged.as_str())]);
}

#[tokio::test]
async fn a_note_goes_by_its_name_and_a_closed_goal_ends() {
    let store = store().await;
    let notes = MemoryScope::new("agent:assistant/mark:notes");
    let plans = MemoryScope::new("agent:assistant/mark:plans");
    let put = |name: &str, text: Option<&str>| NoteChange {
        name: name.to_owned(),
        text: text.map(str::to_owned),
    };
    let write = async |scope: &MemoryScope, kind: Mirrored, change: NoteChange| {
        store.put_docs(kind, scope, vec![change]).await.unwrap();
        tokio::time::sleep(Duration::from_millis(3)).await;
    };
    write(&notes, Mirrored::Note, put("trip", Some("Lisbon"))).await;
    write(&notes, Mirrored::Note, put("menu", Some("soup"))).await;
    write(&plans, Mirrored::Goal, put("7", Some("Learn to juggle"))).await;
    let since = mark().await;
    // A rewrite links to the old text. A note that went and came back has
    // no link, only its name.
    write(&notes, Mirrored::Note, put("trip", Some("Porto"))).await;
    write(&notes, Mirrored::Note, put("menu", None)).await;
    write(&notes, Mirrored::Note, put("menu", Some("salad"))).await;
    write(&plans, Mirrored::Goal, put("7", None)).await;
    write(&plans, Mirrored::Idea, put("7", Some("Buy a kite"))).await;
    let diff = store.changes(&between(since, mark().await)).await.unwrap();
    assert_eq!(changed(&diff), [("soup", "salad"), ("Lisbon", "Porto")]);
    assert_eq!(ended(&diff), ["Learn to juggle"]);
    assert_eq!(added(&diff), ["Buy a kite"], "a goal is never an idea");
    assert_eq!(diff.added.rows[0].kind, RecallKind::Idea);
}

#[tokio::test]
async fn a_change_far_into_a_long_note_shows_the_words_that_changed() {
    let store = store().await;
    let notes = MemoryScope::new("agent:assistant/mark:notes");
    let write = async |end: &str| {
        let text = format!("{}{end}", "packing list ".repeat(60));
        let change = NoteChange {
            name: String::from("trip"),
            text: Some(text),
        };
        store.put_notes(&notes, vec![change]).await.unwrap();
    };
    write("two hats").await;
    let since = mark().await;
    write("one coat").await;
    let diff = store.changes(&between(since, mark().await)).await.unwrap();
    let (from, to) = changed(&diff)[0];
    assert!(
        from.starts_with('…') && from.ends_with("two hats"),
        "{from}"
    );
    assert!(to.starts_with('…') && to.ends_with("one coat"), "{to}");
}

#[tokio::test]
async fn an_ended_fact_names_the_fact_that_made_it_false() {
    let store = store().await;
    edit(&store, vec![add("Ana lives in Lisbon")]).await;
    let since = mark().await;
    let old = store
        .live_fact(&scope(), "memory", "Ana lives in Lisbon")
        .await
        .unwrap()
        .unwrap();
    edit(
        &store,
        vec![add("Ana moved to Porto"), remove("Ana lives in Lisbon")],
    )
    .await;
    let linked = store
        .link_end(old, &scope(), "memory", "Ana moved to Porto")
        .await
        .unwrap();
    assert!(linked);
    let diff = store.changes(&between(since, mark().await)).await.unwrap();
    assert_eq!(ended(&diff), ["Ana lives in Lisbon"]);
    assert_eq!(
        diff.ended.rows[0].ended_by.as_deref(),
        Some("Ana moved to Porto")
    );
}

#[tokio::test]
async fn another_scope_never_shows_and_the_rows_past_the_limit_count() {
    let store = store().await;
    let since = mark().await;
    let other = MemoryScope::new("agent:assistant/ruth");
    store
        .apply(&other, add("Ruth has a boat"), &EditKey::new("ruth"))
        .await
        .unwrap();
    edit(&store, vec![add("one"), add("two"), add("three")]).await;
    let diff = store
        .changes(&Changes {
            limit: 2,
            ..between(since, mark().await)
        })
        .await
        .unwrap();
    assert_eq!(added(&diff), ["three", "two"]);
    assert_eq!((diff.added.more, diff.held_until), (1, 3));
}

#[tokio::test]
async fn a_span_with_no_length_is_refused_and_an_empty_memory_is_empty() {
    let store = store().await;
    assert_eq!(
        store.changes(&between(0, 10)).await.unwrap(),
        Diff::default()
    );
    for (since, until) in [(10, 10), (11, 10)] {
        let error = store.changes(&between(since, until)).await.unwrap_err();
        assert_eq!(error.kind(), autumn_harvest_agent::ErrorKind::Tool);
    }
}

#[test]
fn a_replace_link_to_a_newer_node_never_loops() {
    let version = |id: u64, fate: Fate, replaces: Option<u64>| Version {
        id,
        kind: RecallKind::Fact,
        fate,
        place: Some(String::from("memory")),
        words: format!("words {id}"),
        at: 1,
        replaces,
    };
    let looped = [
        version(3, Fate::Came, Some(2)),
        version(2, Fate::Passed, Some(3)),
        version(1, Fate::Went, None),
    ];
    let sorted = sort(&looped);
    assert_eq!((sorted.added, sorted.ended), (vec![3], vec![1]));
}
