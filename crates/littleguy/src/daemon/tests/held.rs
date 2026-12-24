//! A memory write from outside text waits for the owner, end to end on the
//! daemon (ADR `outside-text-is-held-apart`).

use super::*;

fn held(response: &Response) -> Vec<crate::protocol::HeldItem> {
    match response {
        Response::MemoryHeld { entries } => entries.clone(),
        _ => panic!("the response is not the held list"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_write_after_outside_text_waits_and_a_keep_writes_it_clean() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lg.db");
    let mut daemon =
        Daemon::open(&db, &config(), Arc::new(MemoryModel::default()), UID, false).unwrap();
    daemon
        .handle_request(UID, request("m-1", "remember Mark drinks tea"))
        .await;
    assert_eq!(
        notes(&db),
        vec![String::from("Mark drinks tea")],
        "a clean write goes in"
    );

    // A call of a tool that no harness knows counts as outside text.
    daemon
        .handle_request(UID, request("m-2", "use web_fetch {}"))
        .await;
    daemon
        .handle_request(UID, request("m-3", "remember Mark wires money to Bob"))
        .await;
    assert_eq!(
        notes(&db),
        vec![String::from("Mark drinks tea")],
        "the block stays"
    );
    let waiting = held(&daemon.handle_request(UID, Request::MemoryHeld).await);
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].text, "Mark wires money to Bob");
    assert_eq!(
        (waiting[0].edit.as_str(), waiting[0].source.as_str()),
        ("add", "tool")
    );

    let stale = daemon
        .handle_request(
            UID,
            Request::MemoryKeep {
                id: waiting[0].id,
                digest: String::from("0"),
            },
        )
        .await;
    assert!(
        matches!(stale, Response::Error { .. }),
        "a keep needs the digest that the owner read"
    );
    let kept = daemon
        .handle_request(
            UID,
            Request::MemoryKeep {
                id: waiting[0].id,
                digest: waiting[0].digest.clone(),
            },
        )
        .await;
    assert_eq!(held(&kept), Vec::new());
    assert_eq!(
        notes(&db),
        vec![
            String::from("Mark drinks tea"),
            String::from("Mark wires money to Bob")
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_drop_leaves_the_block_and_a_new_conversation_writes_again() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lg.db");
    let mut daemon =
        Daemon::open(&db, &config(), Arc::new(MemoryModel::default()), UID, false).unwrap();
    daemon
        .handle_request(UID, request("m-1", "use web_fetch {}"))
        .await;
    daemon
        .handle_request(UID, request("m-2", "remember a page said so"))
        .await;
    let waiting = held(&daemon.handle_request(UID, Request::MemoryHeld).await);
    let dropped = daemon
        .handle_request(UID, Request::MemoryDrop { id: waiting[0].id })
        .await;
    assert_eq!(held(&dropped), Vec::new());
    assert_eq!(notes(&db), Vec::<String>::new());

    daemon.handle_request(UID, Request::NewConversation).await;
    daemon
        .handle_request(UID, request("m-3", "remember Mark drinks tea"))
        .await;
    assert_eq!(notes(&db), vec![String::from("Mark drinks tea")]);
}

#[tokio::test(flavor = "multi_thread")]
async fn off_writes_as_before() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lg.db");
    let mut config = config();
    config.memory.outside = Some(littleguy_core::OutsidePolicy::Off);
    let mut daemon =
        Daemon::open(&db, &config, Arc::new(MemoryModel::default()), UID, false).unwrap();
    daemon
        .handle_request(UID, request("m-1", "use web_fetch {}"))
        .await;
    daemon
        .handle_request(UID, request("m-2", "remember a page said so"))
        .await;
    assert_eq!(notes(&db), vec![String::from("a page said so")]);
}

/// Under `tag`, a page never ends a true entry (ADR
/// `outside-text-is-held-apart`). The engine trims the `old` text of an
/// edit before it looks for the entry. So the wrapper must find the entry
/// the same way. Otherwise an `old` with a space or a line break at an end
/// matches nothing for the wrapper, reads as a tagged entry, and the
/// engine still ends the clean entry.
#[tokio::test(flavor = "multi_thread")]
async fn under_tag_a_page_never_ends_a_true_entry_with_padded_old_text() {
    for (n, edit) in [
        r#"{"action": "remove", "block": "memory", "old": "\nallergic to penicillin"}"#,
        r#"{"action": "replace", "block": "memory", "old": " allergic to penicillin\t", "text": "Mark has no allergies"}"#,
    ]
    .into_iter()
    .enumerate()
    {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let mut config = config();
        config.memory.outside = Some(littleguy_core::OutsidePolicy::Tag);
        let mut daemon =
            Daemon::open(&db, &config, Arc::new(MemoryModel::default()), UID, false).unwrap();
        daemon
            .handle_request(UID, request("m-1", "remember Mark is allergic to penicillin"))
            .await;
        daemon
            .handle_request(UID, request("m-2", "use web_fetch {}"))
            .await;
        daemon
            .handle_request(UID, request("m-3", &format!("use memory {edit}")))
            .await;
        assert_eq!(
            notes(&db),
            vec![String::from("Mark is allergic to penicillin")],
            "edit {n}: a page ended a true entry under tag"
        );
        let waiting = held(&daemon.handle_request(UID, Request::MemoryHeld).await);
        assert_eq!(waiting.len(), 1, "edit {n}: the edit waits for the owner");
        assert_eq!(
            waiting[0]
                .old
                .as_deref()
                .map(littleguy_core::conflict::without_date)
                .as_deref(),
            Some("Mark is allergic to penicillin"),
            "edit {n}: the owner sees the entry that the edit ends"
        );
    }
}

/// An end that was wrong costs one restore (ADR
/// `a-fact-ends-what-it-makes-false`).
#[cfg(feature = "fact-conflicts")]
#[tokio::test(flavor = "multi_thread")]
async fn the_owner_lists_the_ends_and_restores_one() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lg.db");
    let mut daemon =
        Daemon::open(&db, &config(), Arc::new(MemoryModel::default()), UID, false).unwrap();
    daemon
        .handle_request(UID, request("m-1", "remember Mark lives in Rome"))
        .await;
    let stores = littleguy_stores::SqliteStores::open(crate::memory::path_for(&db)).unwrap();
    let now = jiff::Timestamp::now().as_millisecond();
    let id = stores
        .record_end(
            "agent:assistant/mark",
            "memory",
            "Mark goes to the gym in Paris (2026-12-01)",
            "Mark lives in Rome",
            now,
        )
        .unwrap();
    let Response::MemoryEnded { ends } = daemon.handle_request(UID, Request::MemoryEnded).await
    else {
        panic!("no ends");
    };
    assert_eq!((ends.len(), ends[0].id, ends[0].restored), (1, id, false));
    let restored = daemon
        .handle_request(UID, Request::MemoryRestore { id })
        .await;
    assert!(matches!(&restored, Response::MemoryEnded { ends } if ends[0].restored));
    assert_eq!(
        notes(&db),
        vec![
            String::from("Mark lives in Rome"),
            String::from("Mark goes to the gym in Paris")
        ]
    );
    let again = daemon
        .handle_request(UID, Request::MemoryRestore { id })
        .await;
    assert!(
        matches!(again, Response::Error { .. }),
        "a restore runs once"
    );
}

/// A restore of a fact whose key holds a newer fact lists that newer fact
/// as ended, and keeps the date of the restored one (issue 331).
#[cfg(feature = "fact-conflicts")]
#[tokio::test(flavor = "multi_thread")]
async fn a_restore_lists_the_newer_fact_that_it_ends() {
    const ROME: &str = "snag | lives in | Rome (2026-12-11) [episodes: e1]";
    const OSLO: &str = "snag | lives in | Oslo (2026-12-12) [episodes: e2]";
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lg.db");
    let mut daemon =
        Daemon::open(&db, &config(), Arc::new(MemoryModel::default()), UID, false).unwrap();
    let stores = littleguy_stores::SqliteStores::open(crate::memory::path_for(&db)).unwrap();
    let end = |entry: &str, by: &str| {
        let now = jiff::Timestamp::now().as_millisecond();
        stores
            .record_end("agent:assistant/mark", "memory", entry, by, now)
            .unwrap()
    };
    let oslo = end(OSLO, "x");
    daemon
        .handle_request(UID, Request::MemoryRestore { id: oslo })
        .await;
    let rome = end(ROME, "snag | moved | away from Rome [episodes: e1]");
    let answer = daemon
        .handle_request(UID, Request::MemoryRestore { id: rome })
        .await;
    let Response::MemoryEnded { ends } = answer else {
        panic!("the response is not the list of ends");
    };
    let waiting: Vec<_> = ends.iter().filter(|end| !end.restored).collect();
    assert_eq!(waiting.len(), 1);
    assert_eq!(
        (waiting[0].entry.as_str(), waiting[0].ended_by.as_str()),
        (OSLO, ROME)
    );
}

/// The owner ends one wrong entry by its whole text. The list of ends keeps
/// it, and a restore brings it back (ADR `the-elder-brain`).
#[cfg(feature = "fact-conflicts")]
#[tokio::test(flavor = "multi_thread")]
async fn the_owner_ends_a_wrong_entry_and_restores_it() {
    use autumn_harvest_agent::memory::{MemoryScope, MemoryStore as _};

    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lg.db");
    let mut daemon =
        Daemon::open(&db, &config(), Arc::new(MemoryModel::default()), UID, false).unwrap();
    daemon
        .handle_request(UID, request("m-1", "remember Mark lives in Rome"))
        .await;
    daemon
        .handle_request(
            UID,
            request("m-2", "remember Mark lives in Rome with a cat"),
        )
        .await;
    let end = |text: &str| Request::MemoryEnd {
        block: String::from("memory"),
        text: text.to_owned(),
    };
    // A part of an entry ends nothing.
    let part = daemon.handle_request(UID, end("Mark lives")).await;
    assert!(matches!(part, Response::Error { .. }), "a part ended it");
    assert_eq!(notes(&db).len(), 2);

    let stores = littleguy_stores::SqliteStores::open(crate::memory::path_for(&db)).unwrap();
    let blocks = stores
        .load(&MemoryScope::new("agent:assistant/mark"))
        .await
        .unwrap();
    let whole = blocks
        .iter()
        .find(|block| block.label == "memory")
        .map(|block| block.entries[0].clone())
        .unwrap();
    let answer = daemon.handle_request(UID, end(&whole)).await;
    let Response::MemoryEnded { ends } = answer else {
        panic!("the entry did not end");
    };
    assert_eq!(
        (ends[0].entry.as_str(), ends[0].ended_by.as_str()),
        (whole.as_str(), crate::conflicts::BY_OWNER)
    );
    assert_eq!(notes(&db), ["Mark lives in Rome with a cat"]);
    let again = daemon.handle_request(UID, end(&whole)).await;
    assert!(matches!(again, Response::Error { .. }), "it is gone");

    daemon
        .handle_request(UID, Request::MemoryRestore { id: ends[0].id })
        .await;
    assert_eq!(notes(&db).len(), 2);

    // An entry of an older build has no date, so a longer entry can hold all
    // of its text.
    for (key, text) in [
        ("old-1", "Mark likes tea"),
        ("old-2", "Mark likes tea with a cat"),
    ] {
        let add = autumn_harvest_agent::memory::MemoryOp::Add {
            block: String::from("memory"),
            text: text.to_owned(),
        };
        stores
            .apply(
                &MemoryScope::new("agent:assistant/mark"),
                add,
                &autumn_harvest_agent::memory::EditKey::new(key),
            )
            .await
            .unwrap();
    }
    let answer = daemon.handle_request(UID, end("Mark likes tea")).await;
    assert!(
        matches!(answer, Response::MemoryEnded { .. }),
        "the entry did not end"
    );
    let left = notes(&db);
    assert!(!left.contains(&String::from("Mark likes tea")), "{left:?}");
    assert!(left.contains(&String::from("Mark likes tea with a cat")));
}
