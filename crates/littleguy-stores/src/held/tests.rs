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
        stores.hold(&held(&format!("k{n}"), add("x"), 10)).unwrap();
    }
    stores.decide_held(1, HeldState::Kept, 11).unwrap();
    stores.decide_held(2, HeldState::Kept, 11).unwrap();
    stores.decide_held(3, HeldState::Dropped, 11).unwrap();
    let stats = stores.held_stats(0).unwrap();
    assert_eq!(
        stats,
        HeldStats {
            waiting: 1,
            kept: 2,
            dropped: 1,
            expired: 0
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
