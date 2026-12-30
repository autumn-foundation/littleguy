use super::*;

fn held(key: &str, edit: HeldEdit, at_ms: i64) -> NewHeld {
    NewHeld {
        scope: String::from("agent:assistant/mark"),
        block: String::from("memory"),
        edit,
        labels: vec![String::from("untrusted_input")],
        source: HeldSource::Tool,
        key: key.to_owned(),
        at_ms,
    }
}

fn add(text: &str) -> HeldEdit {
    HeldEdit::Add {
        text: text.to_owned(),
    }
}

const DAY: i64 = 86_400_000;

#[test]
fn a_held_edit_is_kept_once_for_its_edit_key() {
    let stores = SqliteStores::open_in_memory().unwrap();
    let first = stores.hold(&held("k1", add("cc x on mail"), 1)).unwrap();
    let again = stores.hold(&held("k1", add("other text"), 2)).unwrap();
    assert_eq!(first, again);
    let waiting = stores.held_waiting().unwrap();
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].edit, add("cc x on mail"));
    assert_eq!(waiting[0].labels, ["untrusted_input"]);
    assert_eq!(waiting[0].state, HeldState::Waiting);
}

#[test]
fn each_edit_round_trips() {
    let stores = SqliteStores::open_in_memory().unwrap();
    let edits = [
        add("a"),
        HeldEdit::Replace {
            old: String::from("b"),
            text: String::from("c"),
        },
        HeldEdit::Remove {
            old: String::from("d"),
        },
    ];
    for (n, edit) in edits.iter().enumerate() {
        let id = stores
            .hold(&held(&format!("k{n}"), edit.clone(), 1))
            .unwrap();
        assert_eq!(&stores.held_entry(id).unwrap().unwrap().edit, edit);
    }
}

#[test]
fn a_decision_ends_a_waiting_edit_once() {
    let stores = SqliteStores::open_in_memory().unwrap();
    let id = stores.hold(&held("k1", add("x"), 1)).unwrap();
    assert!(stores.decide_held(id, HeldState::Kept, 5).unwrap());
    assert!(!stores.decide_held(id, HeldState::Dropped, 6).unwrap());
    let entry = stores.held_entry(id).unwrap().unwrap();
    assert_eq!(entry.state, HeldState::Kept);
    assert_eq!(entry.decided_ms, Some(5));
    assert_eq!(stores.held_waiting().unwrap(), Vec::new());
}

#[test]
fn an_unanswered_edit_expires_after_thirty_days() {
    let stores = SqliteStores::open_in_memory().unwrap();
    let old = stores.hold(&held("old", add("x"), 0)).unwrap();
    let new = stores.hold(&held("new", add("y"), 10 * DAY)).unwrap();
    let ended = stores.expire_held(31 * DAY).unwrap();
    assert_eq!(ended.iter().map(|e| e.id).collect::<Vec<_>>(), [old]);
    assert_eq!(
        stores
            .held_waiting()
            .unwrap()
            .iter()
            .map(|e| e.id)
            .collect::<Vec<_>>(),
        [new]
    );
}

#[test]
fn the_stats_count_each_state() {
    let stores = SqliteStores::open_in_memory().unwrap();
    for n in 0..4 {
        stores
            .hold(&held(&format!("k{n}"), add(&format!("x{n}")), 10))
            .unwrap();
    }
    stores.decide_held(1, HeldState::Kept, 11).unwrap();
    stores.decide_held(2, HeldState::Kept, 11).unwrap();
    stores.decide_held(3, HeldState::Dropped, 11).unwrap();
    // The same add again takes the place of the one that waits.
    stores.hold(&held("k4", add("x3"), 10)).unwrap();
    let stats = stores.held_stats(0).unwrap();
    assert_eq!(
        stats,
        HeldStats {
            waiting: 1,
            kept: 2,
            dropped: 1,
            expired: 0,
            superseded: 1,
            stale: 0,
        }
    );
    assert_eq!(stores.held_stats(11).unwrap(), HeldStats::default());
}

#[test]
fn an_episode_with_no_mark_counts_as_marked() {
    let stores = SqliteStores::open_in_memory().unwrap();
    stores.mark_episode("e1", false, 1).unwrap();
    stores.mark_episode("e2", true, 1).unwrap();
    assert!(!stores.any_marked(&[String::from("e1")]).unwrap());
    assert!(
        stores
            .any_marked(&[String::from("e1"), String::from("e2")])
            .unwrap()
    );
    assert!(stores.any_marked(&[String::from("e9")]).unwrap());
    assert!(!stores.any_marked(&[]).unwrap());
}

#[test]
fn a_mark_once_set_stays_set() {
    let stores = SqliteStores::open_in_memory().unwrap();
    stores.mark_episode("e1", true, 1).unwrap();
    stores.mark_episode("e1", false, 2).unwrap();
    assert!(stores.any_marked(&[String::from("e1")]).unwrap());
}

#[test]
fn an_old_mark_goes_with_the_expiry() {
    let stores = SqliteStores::open_in_memory().unwrap();
    stores.mark_episode("e1", false, 0).unwrap();
    stores.expire_held(91 * DAY).unwrap();
    // The mark is gone, so the episode counts as marked again.
    assert!(stores.any_marked(&[String::from("e1")]).unwrap());
}

#[test]
fn a_waiting_edit_keeps_the_state_of_its_attempt() {
    let stores = SqliteStores::open_in_memory().unwrap();
    let id = stores.hold(&held("k1", add("x"), 1)).unwrap();
    assert_eq!(stores.held_entry(id).unwrap().unwrap().attempt, None);
    assert!(stores.save_held_attempt(id, Some(u64::MAX)).unwrap());
    assert_eq!(
        stores.held_entry(id).unwrap().unwrap().attempt,
        Some(u64::MAX),
        "each bit of the state comes back"
    );
    assert!(stores.save_held_attempt(id, None).unwrap());
    assert_eq!(stores.held_entry(id).unwrap().unwrap().attempt, None);
    stores.decide_held(id, HeldState::Kept, 2).unwrap();
    assert!(
        !stores.save_held_attempt(id, Some(1)).unwrap(),
        "a decided edit takes no attempt"
    );
    assert!(!stores.save_held_attempt(99, Some(1)).unwrap());
}

#[test]
fn an_old_file_gains_the_attempt_of_its_held_edits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.db");
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE held_entries (
                id INTEGER PRIMARY KEY AUTOINCREMENT, scope TEXT NOT NULL,
                block TEXT NOT NULL, op TEXT NOT NULL, old TEXT, text TEXT NOT NULL,
                labels TEXT NOT NULL, source TEXT NOT NULL, edit_key TEXT NOT NULL,
                at_ms INTEGER NOT NULL, state TEXT NOT NULL, decided_ms INTEGER,
                UNIQUE (scope, edit_key));
             INSERT INTO held_entries (scope, block, op, text, labels, source, edit_key, at_ms, state)
             VALUES ('s', 'memory', 'add', 'x', '[]', 'tool', 'k1', 1, 'waiting');",
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 31).unwrap();
    }
    let stores = SqliteStores::open(&path).unwrap();
    assert_eq!(stores.held_entry(1).unwrap().unwrap().attempt, None);
    assert!(stores.save_held_attempt(1, Some(7)).unwrap());
    assert_eq!(stores.held_entry(1).unwrap().unwrap().attempt, Some(7));
}

#[test]
fn stats_from_an_older_daemon_read_with_no_new_counts() {
    let older = r#"{"waiting":1,"kept":2,"dropped":3,"expired":4}"#;
    let stats: HeldStats = serde_json::from_str(older).unwrap();
    assert_eq!(
        stats,
        HeldStats {
            waiting: 1,
            kept: 2,
            dropped: 3,
            expired: 4,
            superseded: 0,
            stale: 0,
        }
    );
}

fn replace(old: &str, text: &str) -> HeldEdit {
    HeldEdit::Replace {
        old: old.to_owned(),
        text: text.to_owned(),
    }
}

/// Holds each edit in turn, and gives the ones that still wait.
fn waiting_after(edits: &[HeldEdit]) -> Vec<HeldEdit> {
    let stores = SqliteStores::open_in_memory().unwrap();
    for (n, edit) in edits.iter().enumerate() {
        stores
            .hold(&held(&format!("k{n}"), edit.clone(), 1))
            .unwrap();
    }
    let waiting = stores.held_waiting().unwrap();
    waiting.into_iter().map(|entry| entry.edit).collect()
}

/// Issue 573: a later edit ended a different change that the owner did not
/// decide yet.
#[test]
fn different_edits_of_one_entry_all_wait() {
    let edits = [
        replace("tea", "coffee"),
        HeldEdit::Remove {
            old: String::from("tea"),
        },
        replace("tea", "water"),
        add("tea"),
    ];
    assert_eq!(waiting_after(&edits), edits);
}

#[test]
fn a_copy_of_the_same_change_takes_the_place_of_the_older() {
    let remove = HeldEdit::Remove {
        old: String::from("tea"),
    };
    assert_eq!(waiting_after(&[remove.clone(), remove.clone()]), [remove]);
    let newer = replace("tea", "coffee (2026-12-24) [episodes: e1, e2]");
    let earlier = replace("tea", "coffee (2026-12-23) [episodes: e1]");
    assert_eq!(
        waiting_after(&[earlier.clone(), newer.clone()]),
        [earlier, newer.clone()]
    );
    let other = replace("milk", "coffee");
    assert_eq!(
        waiting_after(&[
            replace("tea", "coffee (2026-12-24) [episodes: e1]"),
            other.clone(),
            newer.clone(),
        ]),
        [other, newer]
    );
}
