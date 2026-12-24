use super::*;

#[test]
fn a_retry_and_the_same_sources_keep_one_open_ask() {
    let stores = SqliteStores::open_in_memory().unwrap();
    let first = stores
        .add_outside_merge("k1", "[]", "d1", None, 10)
        .unwrap();
    assert_eq!(
        stores
            .add_outside_merge("k1", "[]", "d1", None, 11)
            .unwrap(),
        first
    );
    assert_eq!(
        stores
            .add_outside_merge("k2", "[]", "d1", None, 12)
            .unwrap(),
        first,
        "an open ask of the same sources stands"
    );
    let other = stores
        .add_outside_merge("k3", "[]", "d2", None, 13)
        .unwrap();
    assert_ne!(other, first);
    let open: Vec<i64> = stores
        .open_outside_merges()
        .unwrap()
        .iter()
        .map(|ask| ask.id)
        .collect();
    assert_eq!(open, [first, other]);
}

#[test]
fn a_closed_ask_leaves_the_open_list_and_closes_once() {
    let stores = SqliteStores::open_in_memory().unwrap();
    let id = stores
        .add_outside_merge("k1", "[]", "d1", None, 10)
        .unwrap();
    assert!(stores.close_outside_merge(id, DECLINED).unwrap());
    assert!(!stores.close_outside_merge(id, ACCEPTED).unwrap());
    assert_eq!(stores.outside_merge(id).unwrap().unwrap().state, DECLINED);
    assert_eq!(stores.open_outside_merges().unwrap().len(), 0);
    let again = stores
        .add_outside_merge("k2", "[]", "d1", None, 20)
        .unwrap();
    assert_ne!(again, id, "a declined ask does not stand for a new one");
    assert!(stores.close_outside_merge(again, DECLINED).unwrap());
    let same_key = stores
        .add_outside_merge("k1", "[]", "d1", None, 30)
        .unwrap();
    assert_ne!(same_key, id, "a closed ask frees its key");
    assert_eq!(stores.open_outside_merges().unwrap().len(), 1);
}

/// Issue 545: the freed key of a closed ask is no key that an owner call
/// can send.
#[test]
fn a_freed_key_never_takes_the_key_of_another_ask() {
    let stores = SqliteStores::open_in_memory().unwrap();
    let first = stores.add_outside_merge("a", "[]", "d1", None, 10).unwrap();
    assert!(stores.close_outside_merge(first, DECLINED).unwrap());
    let second = stores
        .add_outside_merge(&format!("a:{first}"), "[]", "d2", None, 20)
        .unwrap();
    let third = stores.add_outside_merge("a", "[]", "d3", None, 30).unwrap();
    let open: Vec<i64> = stores
        .open_outside_merges()
        .unwrap()
        .iter()
        .map(|ask| ask.id)
        .collect();
    assert_eq!(open, [second, third]);
}

#[test]
fn the_store_keeps_the_newest_closed_asks() {
    let stores = SqliteStores::open_in_memory().unwrap();
    for n in 0..=MAX_CLOSED {
        let id = stores
            .add_outside_merge(&format!("k{n}"), "[]", &format!("d{n}"), None, n)
            .unwrap();
        stores.close_outside_merge(id, DECLINED).unwrap();
    }
    stores
        .add_outside_merge("last", "[]", "last", None, 99)
        .unwrap();
    assert!(stores.outside_merge(1).unwrap().is_none());
    assert!(stores.outside_merge(2).unwrap().is_some());
}

/// Issue 544: the retry of an ask that the owner accepted opens no second
/// ask, by its key or by its sources.
#[test]
fn an_accepted_ask_stands_until_its_merge_is_undone() {
    let stores = SqliteStores::open_in_memory().unwrap();
    let id = stores
        .add_outside_merge("k1", "[]", "d1", None, 10)
        .unwrap();
    assert_eq!(stores.accepted_outside_merge("k1", "d1").unwrap(), None);
    assert!(stores.close_outside_merge(id, ACCEPTED).unwrap());
    for (key, digest) in [("k1", "d1"), ("k1", "d2"), ("k2", "d1")] {
        assert_eq!(
            stores
                .add_outside_merge(key, "[]", digest, None, 20)
                .unwrap(),
            id,
            "{key} {digest}"
        );
        let found = stores.accepted_outside_merge(key, digest).unwrap();
        assert_eq!(found.map(|ask| ask.id), Some(id));
    }
    assert_eq!(stores.open_outside_merges().unwrap(), []);
    let again = stores
        .add_outside_merge("k1", "[]", "d1", Some(id), 30)
        .unwrap();
    assert_ne!(again, id, "an undone merge may be asked for again");
    assert!(stores.close_outside_merge(again, ACCEPTED).unwrap());
    assert_eq!(
        stores
            .add_outside_merge("k1", "[]", "d1", Some(id), 40)
            .unwrap(),
        again,
        "only the ask that was undone stands no more"
    );
}
