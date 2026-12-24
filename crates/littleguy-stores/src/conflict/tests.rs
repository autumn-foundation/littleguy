use crate::SqliteStores;

const SCOPE: &str = "agent:assistant/mark";

#[test]
fn the_backlog_keeps_each_fact_once_oldest_first() {
    let stores = SqliteStores::open_in_memory().unwrap();
    assert_eq!(stores.newest_check(SCOPE).unwrap(), None);
    stores
        .enqueue_check(SCOPE, "memory", "a | b | c", 1)
        .unwrap();
    stores
        .enqueue_check(SCOPE, "memory", "a | b | c", 2)
        .unwrap();
    stores
        .enqueue_check(SCOPE, "memory", "d | e | f", 3)
        .unwrap();
    stores
        .enqueue_check("other", "memory", "g | h | i", 4)
        .unwrap();
    let due = stores.checks_due(SCOPE, 10).unwrap();
    assert_eq!(due.len(), 2);
    assert_eq!(due[0].fact, "a | b | c");
    assert_eq!(due[0].at_ms, 1, "a second enqueue keeps the first");
    assert_eq!(stores.checks_due(SCOPE, 1).unwrap().len(), 1);
    assert_eq!(stores.newest_check(SCOPE).unwrap(), Some(3));
    assert_eq!(
        stores.checks_after(SCOPE, due[0].id).unwrap(),
        vec![(String::from("memory"), String::from("d | e | f"))],
        "only the newer fact of the same scope"
    );
    assert_eq!(stores.checks_after(SCOPE, due[1].id).unwrap(), Vec::new());
    assert_eq!(stores.check_failed(due[0].id).unwrap(), 1);
    assert_eq!(stores.check_failed(due[0].id).unwrap(), 2);
    stores.check_done(due[0].id).unwrap();
    assert_eq!(
        stores.check_failed(due[0].id).unwrap(),
        0,
        "a done fact counts nothing"
    );
    assert_eq!(stores.checks_due(SCOPE, 10).unwrap()[0].fact, "d | e | f");
}

#[test]
fn an_end_restores_once() {
    let stores = SqliteStores::open_in_memory().unwrap();
    let id = stores
        .record_end(SCOPE, "memory", "gym in Paris", "lives in Rome", 10)
        .unwrap();
    stores.record_end(SCOPE, "memory", "old", "new", 5).unwrap();
    let ends = stores.ends_since(6).unwrap();
    assert_eq!(ends.len(), 1);
    assert_eq!(ends[0].ended_by, "lives in Rome");
    assert!(stores.restore_end(id, 20).unwrap());
    assert!(!stores.restore_end(id, 21).unwrap());
    assert_eq!(stores.fact_end(id).unwrap().unwrap().restored_ms, Some(20));
    assert_eq!(stores.fact_end(99).unwrap(), None);
}

#[test]
fn an_end_keeps_the_state_of_its_restore_attempt() {
    let stores = SqliteStores::open_in_memory().unwrap();
    let id = stores.record_end(SCOPE, "memory", "old", "new", 1).unwrap();
    assert_eq!(stores.fact_end(id).unwrap().unwrap().attempt, None);
    assert!(
        stores
            .save_end_attempt(id, Some(u64::MAX), Some("newer"))
            .unwrap()
    );
    assert_eq!(
        stores.fact_end(id).unwrap().unwrap().attempt,
        Some(u64::MAX)
    );
    assert!(stores.save_end_attempt(id, None, Some("newer")).unwrap());
    assert_eq!(stores.fact_end(id).unwrap().unwrap().attempt, None);
    assert_eq!(stores.fact_end(id).unwrap().unwrap().displaced, None);
    stores.restore_end(id, 2).unwrap();
    assert!(
        !stores.save_end_attempt(id, Some(1), None).unwrap(),
        "a restored end takes no attempt"
    );
    assert!(!stores.save_end_attempt(99, Some(1), None).unwrap());
}

#[test]
fn an_old_file_gains_the_attempt_of_its_ends() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.db");
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE fact_ends (
                id INTEGER PRIMARY KEY AUTOINCREMENT, scope TEXT NOT NULL,
                block TEXT NOT NULL, entry TEXT NOT NULL, ended_by TEXT NOT NULL,
                at_ms INTEGER NOT NULL, restored_ms INTEGER);
             INSERT INTO fact_ends (scope, block, entry, ended_by, at_ms)
             VALUES ('s', 'memory', 'old', 'new', 1);",
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 31).unwrap();
    }
    let stores = SqliteStores::open(&path).unwrap();
    assert_eq!(stores.fact_end(1).unwrap().unwrap().attempt, None);
    assert!(stores.save_end_attempt(1, Some(7), None).unwrap());
    assert_eq!(stores.fact_end(1).unwrap().unwrap().attempt, Some(7));
}

#[test]
fn a_restore_gives_the_fact_that_it_replaced_an_end_once() {
    let stores = SqliteStores::open_in_memory().unwrap();
    let id = stores.record_end(SCOPE, "memory", "old", "new", 1).unwrap();
    assert!(stores.save_end_attempt(id, Some(7), Some("newer")).unwrap());
    assert_eq!(stores.ends_since(0).unwrap().len(), 1);
    assert!(stores.restore_end(id, 2).unwrap());
    assert!(!stores.restore_end(id, 3).unwrap());
    let ends = stores.ends_since(2).unwrap();
    assert_eq!(ends.len(), 1);
    assert_eq!(
        (ends[0].scope.as_str(), ends[0].block.as_str()),
        (SCOPE, "memory")
    );
    assert_eq!(
        (ends[0].entry.as_str(), ends[0].ended_by.as_str()),
        ("newer", "old")
    );
    assert_eq!((ends[0].at_ms, ends[0].restored_ms), (2, None));
    assert_eq!(
        (ends[0].attempt, ends[0].displaced.as_deref()),
        (None, None)
    );
}
