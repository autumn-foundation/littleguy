use std::collections::BTreeSet;
use std::future::Future;
use std::task::{Context, Poll, Waker};

use autumn_harvest_agent::AgentStop;
use autumn_harvest_agent::episode::{Episode, EpisodeStore, PassMark};
use autumn_harvest_agent::memory::{
    EditKey, InMemoryMemoryStore, MemoryChange, MemoryOp, MemoryScope, MemoryStore, MemoryUndo,
    MemoryUndone,
};
use proptest::prelude::*;

use super::{SCHEMA_VERSION, SqliteStores, StoreError};

/// Runs a store future. Every store call is ready at once.
pub fn now<T>(future: impl Future<Output = T>) -> T {
    let mut future = std::pin::pin!(future);
    match future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("a store call waited"),
    }
}

fn scope() -> MemoryScope {
    MemoryScope::new("agent:assistant/mark")
}

fn add(text: &str) -> MemoryOp {
    MemoryOp::Add {
        block: String::from("memory"),
        text: String::from(text),
    }
}

fn remove(old: &str) -> MemoryOp {
    MemoryOp::Remove {
        block: String::from("memory"),
        old: String::from(old),
    }
}

fn entries(store: &SqliteStores) -> Vec<String> {
    let blocks = now(MemoryStore::load(store, &scope())).unwrap();
    blocks
        .into_iter()
        .find(|block| block.label == "memory")
        .unwrap()
        .entries
}

fn episode(id: &str) -> Episode {
    Episode {
        id: String::from(id),
        text: format!("the answer of {id}"),
        stop: AgentStop::Completed,
        at_ms: 1,
        labels: BTreeSet::new(),
    }
}

#[test]
fn a_memory_edit_survives_a_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let store = SqliteStores::open(&path).unwrap();
    now(store.apply(&scope(), add("Mark drinks tea"), &EditKey::new("k1"))).unwrap();
    drop(store);

    let store = SqliteStores::open(&path).unwrap();
    assert_eq!(entries(&store), vec![String::from("Mark drinks tea")]);
    // A new scope starts with the default blocks.
    let other = now(MemoryStore::load(&store, &MemoryScope::new("other"))).unwrap();
    assert_eq!(other.len(), 2);
    assert!(other.iter().all(|block| block.entries.is_empty()));
}

/// The size of each block of the test scope, by label.
fn limits(store: &SqliteStores) -> Vec<(String, usize)> {
    now(MemoryStore::load(store, &scope()))
        .unwrap()
        .into_iter()
        .map(|block| (block.label, block.limit_chars))
        .collect()
}

#[test]
fn set_limits_sizes_new_and_stored_blocks_and_never_drops_an_entry() {
    let store = SqliteStores::open_in_memory().unwrap();
    // A new scope takes the configured sizes.
    store
        .set_limits(&[("memory", 16_000), ("user", 4_000)])
        .unwrap();
    assert_eq!(
        limits(&store),
        [
            (String::from("memory"), 16_000),
            (String::from("user"), 4_000)
        ]
    );
    // A stored scope grows, and an edit that the old size refused now fits.
    let long = "x".repeat(3_000);
    now(store.apply(&scope(), add(&long), &EditKey::new("k1"))).unwrap();
    store.set_limits(&[("memory", 20_000)]).unwrap();
    assert_eq!(limits(&store)[0], (String::from("memory"), 20_000));
    assert_eq!(
        limits(&store)[1],
        (String::from("user"), 4_000),
        "unnamed keeps"
    );
    // A smaller size stops at what the entries use, so nothing is lost.
    store.set_limits(&[("memory", 100)]).unwrap();
    assert_eq!(limits(&store)[0], (String::from("memory"), 3_000));
    assert_eq!(entries(&store), [long]);
    let full = now(store.apply(&scope(), add("one more"), &EditKey::new("k2")));
    assert!(full.is_err(), "the block is full at its floor");
}

#[test]
fn an_edit_key_applies_once() {
    let store = SqliteStores::open_in_memory().unwrap();
    now(store.apply(&scope(), add("a"), &EditKey::new("k1"))).unwrap();
    now(store.apply(&scope(), remove("a"), &EditKey::new("k2"))).unwrap();
    // The retry of k1 changes nothing and returns the block as it is.
    let retry = now(store.apply(&scope(), add("a"), &EditKey::new("k1"))).unwrap();
    assert_eq!(retry.entries, Vec::<String>::new());
    assert_eq!(entries(&store), Vec::<String>::new());
}

#[test]
fn a_failed_edit_keeps_its_failure() {
    let store = SqliteStores::open_in_memory().unwrap();
    let first = now(store.apply(&scope(), remove("tea"), &EditKey::new("k1"))).unwrap_err();
    now(store.apply(&scope(), add("tea"), &EditKey::new("k2"))).unwrap();
    // The entry exists now, but the retry of k1 gets its first answer.
    let retry = now(store.apply(&scope(), remove("tea"), &EditKey::new("k1"))).unwrap_err();
    assert_eq!(retry, first);
    assert_eq!(entries(&store), vec![String::from("tea")]);
}

#[test]
fn an_edit_to_an_unknown_block_is_refused() {
    let store = SqliteStores::open_in_memory().unwrap();
    let op = MemoryOp::Add {
        block: String::from("nope"),
        text: String::from("x"),
    };
    let error = now(store.apply(&scope(), op.clone(), &EditKey::new("k1"))).unwrap_err();
    assert!(error.message().contains("nope"));
    assert_eq!(
        now(store.apply(&scope(), op, &EditKey::new("k1"))).unwrap_err(),
        error
    );
}

#[test]
fn an_entry_keeps_its_flow_labels() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let store = SqliteStores::open(&path).unwrap();
    let labels = BTreeSet::from([String::from("untrusted")]);
    now(store.apply_labelled(&scope(), add("from the web"), &EditKey::new("k1"), &labels)).unwrap();
    drop(store);

    let store = SqliteStores::open(&path).unwrap();
    let blocks = now(MemoryStore::load(&store, &scope())).unwrap();
    assert_eq!(
        autumn_harvest_agent::memory::snapshot_labels(&blocks),
        labels
    );
}

#[test]
fn a_memory_clear_removes_the_entries_and_the_keys() {
    let store = SqliteStores::open_in_memory().unwrap();
    now(store.apply(&scope(), add("a"), &EditKey::new("k1"))).unwrap();
    now(MemoryStore::clear(&store, &scope())).unwrap();
    assert_eq!(entries(&store), Vec::<String>::new());
    // The key is gone too, so the same edit applies again.
    now(store.apply(&scope(), add("a"), &EditKey::new("k1"))).unwrap();
    assert_eq!(entries(&store), vec![String::from("a")]);
}

#[test]
fn the_oldest_edit_keys_are_forgotten() {
    let store = SqliteStores::open_in_memory().unwrap();
    let total = super::MAX_EDIT_KEYS + 2;
    for n in 0..total {
        let key = EditKey::new(format!("k{n}"));
        now(store.apply(&scope(), add("same"), &key)).unwrap();
    }
    let kept: i64 = store
        .read(|conn| Ok(conn.query_row("SELECT COUNT(*) FROM memory_edits", [], |row| row.get(0))?))
        .unwrap();
    assert_eq!(kept, super::MAX_EDIT_KEYS);
}

#[test]
fn the_episode_log_survives_a_reopen_and_appends_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let store = SqliteStores::open(&path).unwrap();
    let first = now(store.append(&scope(), &EditKey::new("a1"), episode("e1"), 10)).unwrap();
    let retry = now(store.append(&scope(), &EditKey::new("a1"), episode("e1"), 10)).unwrap();
    assert_eq!(first.pending, 1);
    assert_eq!(retry.pending, 1);
    drop(store);

    let store = SqliteStores::open(&path).unwrap();
    let log = now(EpisodeStore::load(&store, &scope())).unwrap();
    let ids: Vec<&str> = log.episodes().map(|episode| episode.id.as_str()).collect();
    assert_eq!(ids, vec!["e1"]);
}

#[test]
fn a_pass_marks_its_episodes_once() {
    let store = SqliteStores::open_in_memory().unwrap();
    now(store.append(&scope(), &EditKey::new("a1"), episode("e1"), 10)).unwrap();
    now(store.append(&scope(), &EditKey::new("a2"), episode("e2"), 10)).unwrap();
    let mark = PassMark {
        key: EditKey::new("p1"),
        generation: 0,
        episodes: vec![String::from("e1")],
        dropped: 0,
        facts: vec![String::from("Mark likes tea")],
    };
    assert!(now(store.mark(&scope(), mark.clone())).unwrap());
    assert!(now(store.mark(&scope(), mark)).unwrap());
    let log = now(EpisodeStore::load(&store, &scope())).unwrap();
    assert_eq!(log.pending_len(), 1);
    assert_eq!(log.derived().count(), 1);
}

#[test]
fn an_episode_clear_answers_a_retry_with_its_first_counts() {
    let store = SqliteStores::open_in_memory().unwrap();
    now(store.append(&scope(), &EditKey::new("a1"), episode("e1"), 10)).unwrap();
    let first = now(EpisodeStore::clear(&store, &scope(), &EditKey::new("c1"))).unwrap();
    let retry = now(EpisodeStore::clear(&store, &scope(), &EditKey::new("c1"))).unwrap();
    assert_eq!(first.episodes, 1);
    assert_eq!(retry, first);
    let log = now(EpisodeStore::load(&store, &scope())).unwrap();
    assert!(log.is_empty());
    assert_eq!(log.generation(), 1);
    // A pass that read the old generation marks nothing.
    let stale = PassMark {
        key: EditKey::new("p1"),
        generation: 0,
        episodes: vec![String::from("e1")],
        dropped: 0,
        facts: Vec::new(),
    };
    assert!(!now(store.mark(&scope(), stale)).unwrap());
}

#[test]
fn a_sent_report_is_remembered_across_a_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let store = SqliteStores::open(&path).unwrap();
    assert!(!store.was_sent("run:0").unwrap());
    store.mark_sent("run:0").unwrap();
    store.mark_sent("run:0").unwrap();
    drop(store);
    let store = SqliteStores::open(&path).unwrap();
    assert!(store.was_sent("run:0").unwrap());
    assert!(!store.was_sent("run:1").unwrap());
}

#[test]
fn a_file_of_the_first_schema_opens() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.pragma_update(None, "user_version", 1).unwrap();
    drop(conn);
    let store = SqliteStores::open(&path).unwrap();
    store.mark_sent("k").unwrap();
    assert!(store.was_sent("k").unwrap());
}

#[test]
fn a_newer_schema_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
        .unwrap();
    drop(conn);
    let error = SqliteStores::open(&path).unwrap_err();
    assert!(matches!(error, StoreError::Schema { found } if found == SCHEMA_VERSION + 1));
}

#[test]
fn a_value_that_does_not_decode_is_a_decode_error() {
    let store = SqliteStores::open_in_memory().unwrap();
    store
        .write(|tx| {
            tx.execute(
                "INSERT INTO memory_scopes (scope, blocks) VALUES (?1, 'not json')",
                [scope().as_str()],
            )?;
            Ok(())
        })
        .unwrap();
    let error = now(MemoryStore::load(&store, &scope())).unwrap_err();
    assert!(error.message().contains("does not decode"));
}

#[test]
fn the_debug_output_shows_no_entry() {
    let store = SqliteStores::open_in_memory().unwrap();
    now(store.apply(&scope(), add("a secret"), &EditKey::new("k1"))).unwrap();
    assert!(!format!("{store:?}").contains("secret"));
}

/// One step of the conformance property.
#[derive(Debug, Clone)]
enum Step {
    Edit { op: MemoryOp, key: u8 },
    Clear,
}

fn step() -> impl Strategy<Value = Step> {
    let text = prop::sample::select(vec!["tea", "coffee", "tea and cake", " ", "x"]);
    let block = prop::sample::select(vec!["memory", "user", "nope"]);
    let op = (0..3_u8, block, text.clone(), text).prop_map(|(kind, block, old, text)| {
        let block = String::from(block);
        match kind {
            0 => MemoryOp::Add {
                block,
                text: String::from(text),
            },
            1 => MemoryOp::Replace {
                block,
                old: String::from(old),
                text: String::from(text),
            },
            _ => MemoryOp::Remove {
                block,
                old: String::from(old),
            },
        }
    });
    prop_oneof![
        9 => (op, 0..6_u8).prop_map(|(op, key)| Step::Edit { op, key }),
        1 => Just(Step::Clear),
    ]
}

proptest! {
    /// The SQLite store answers every edit as the engine's own store does.
    #[test]
    fn the_sqlite_store_matches_the_engine_store(steps in prop::collection::vec(step(), 1..40)) {
        let sqlite = SqliteStores::open_in_memory().unwrap();
        let engine = InMemoryMemoryStore::new();
        for step in steps {
            match step {
                Step::Edit { op, key } => {
                    let key = EditKey::new(format!("k{key}"));
                    let ours = now(sqlite.apply(&scope(), op.clone(), &key));
                    let theirs = now(engine.apply(&scope(), op, &key));
                    // An unknown block names the known blocks only in the
                    // engine message, so compare the outcome, then the block.
                    prop_assert_eq!(ours.is_ok(), theirs.is_ok());
                    if let (Ok(ours), Ok(theirs)) = (ours, theirs) {
                        prop_assert_eq!(ours, theirs);
                    }
                }
                Step::Clear => {
                    now(MemoryStore::clear(&sqlite, &scope())).unwrap();
                    now(MemoryStore::clear(&engine, &scope())).unwrap();
                }
            }
            prop_assert_eq!(
                now(MemoryStore::load(&sqlite, &scope())).unwrap(),
                now(MemoryStore::load(&engine, &scope())).unwrap()
            );
        }
    }
}

mod approvals {
    use serde_json::{Value, json};

    use crate::approvals::{MAX_APPROVALS, Notice};
    use crate::{SqliteStores, Verdict};

    fn store() -> SqliteStores {
        SqliteStores::open_in_memory().unwrap()
    }

    fn notice<'a>(key: &'a str, signal: &'a str, arguments: &'a Value) -> Notice<'a> {
        Notice {
            key,
            execution: "e1",
            signal,
            tool: "run_code",
            arguments,
            truncated: false,
            reason: "ask",
        }
    }

    #[test]
    fn a_record_keeps_the_first_goal_of_its_run() {
        let stores = store();
        let id = stores
            .record_notice(&notice("r:e:s1", "tool_approval:1:0:c", &json!({})))
            .unwrap();
        assert_eq!(stores.approval_goal(id).unwrap(), None);
        stores.keep_approval_goal(id, "find tea").unwrap();
        stores.keep_approval_goal(id, "find milk").unwrap();
        assert_eq!(
            stores.approval_goal(id).unwrap().as_deref(),
            Some("find tea")
        );
        assert_eq!(stores.approval_goal(id + 1).unwrap(), None);
    }

    /// Other changes took versions 40 and 41, so a file can have either one
    /// and no goal.
    #[test]
    fn a_file_of_an_earlier_version_gets_the_goal_and_keeps_its_records() {
        for version in [39, 40, 41] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("memory.db");
            let id = SqliteStores::open(&path)
                .unwrap()
                .record_notice(&notice("r:e:s1", "tool_approval:1:0:c", &json!({})))
                .unwrap();
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch("ALTER TABLE approvals DROP COLUMN goal")
                .unwrap();
            conn.pragma_update(None, "user_version", version).unwrap();
            drop(conn);
            let stores = SqliteStores::open(&path).unwrap();
            assert_eq!(stores.approval_goal(id).unwrap(), None, "{version}");
            stores.keep_approval_goal(id, "find tea").unwrap();
            let goal = stores.approval_goal(id).unwrap();
            assert_eq!(goal.as_deref(), Some("find tea"), "{version}");
            drop(stores);
            let conn = rusqlite::Connection::open(&path).unwrap();
            let found: i64 = conn
                .query_row("PRAGMA user_version", [], |row| row.get(0))
                .unwrap();
            assert_eq!(found, crate::SCHEMA_VERSION);
        }
    }

    #[test]
    fn a_notice_is_claimed_decided_and_closed_once() {
        let stores = store();
        let args = json!({"runtime": "sh", "code": "echo hi"});
        let signal = "tool_approval:1:0:call-1";
        let id = stores
            .record_notice(&notice("r:e:s1", signal, &args))
            .unwrap();
        // A notice opens the record, before the daemon sees the wait.
        let open = stores.open_approvals().unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].requester, None);

        let record = stores
            .claim_wait(signal, "e1", Some("cli"))
            .unwrap()
            .unwrap();
        assert_eq!(record.id, id);
        assert_eq!(record.arguments, args);
        assert!(!record.truncated);
        assert_eq!(record.signal.as_deref(), Some(signal));
        assert_eq!(record.requester.as_deref(), Some("cli"));

        // A second sight of the same wait keeps the first requester.
        let again = stores
            .claim_wait(signal, "e1", Some("other"))
            .unwrap()
            .unwrap();
        assert_eq!(again.requester.as_deref(), Some("cli"));

        assert_eq!(stores.open_approvals().unwrap(), vec![again]);
        assert!(stores.set_verdict(id, Verdict::Approved).unwrap());
        assert!(!stores.set_verdict(id, Verdict::Denied).unwrap());
        assert_eq!(
            stores.approval(id).unwrap().unwrap().verdict,
            Some(Verdict::Approved)
        );

        stores.close_approval(id).unwrap();
        assert_eq!(stores.open_approvals().unwrap().len(), 0);
        assert!(stores.approval(id).unwrap().unwrap().closed);
        assert_eq!(stores.approval(id + 1).unwrap(), None);
        assert_eq!(stores.claim_wait(signal, "e1", None).unwrap(), None);
    }

    #[test]
    fn a_retried_notice_keeps_one_record() {
        // The engine retries the notice activity, so one wait can send its
        // notice more than once.
        let stores = store();
        let args = json!({"code": "a"});
        let first = stores
            .record_notice(&notice("r:e:s", "tool_approval:0:0:c", &args))
            .unwrap();
        let second = stores
            .record_notice(&notice(
                "r:e:s",
                "tool_approval:0:0:c",
                &json!({"code": "b"}),
            ))
            .unwrap();
        assert_eq!(first, second);
        let open = stores.open_approvals().unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].arguments, args);
    }

    #[test]
    fn a_wait_of_a_later_op_with_the_same_signal_gets_its_own_record() {
        // Each op starts its rounds at 0. A provider that uses one call id
        // again gives the wait of a later op the same signal name. The
        // notice key holds the run, so the two waits stay apart.
        let stores = store();
        let signal = "tool_approval:0:0:call_0";
        let old_args = json!({"code": "old"});
        let old = stores
            .record_notice(&notice("1:s1:e:sig", signal, &old_args))
            .unwrap();
        stores.claim_wait(signal, "e1", None).unwrap().unwrap();
        stores.close_approval(old).unwrap();
        let new_args = json!({"code": "new"});
        let new = stores
            .record_notice(&notice("1:s2:e:sig", signal, &new_args))
            .unwrap();
        assert_ne!(old, new);
        let record = stores.claim_wait(signal, "e1", None).unwrap().unwrap();
        assert_eq!(record.id, new);
        assert_eq!(record.arguments["code"], "new");
        assert_eq!(stores.open_approvals().unwrap(), vec![record]);
        assert_eq!(stores.approval(old).unwrap().unwrap().signal, None);
    }

    #[test]
    fn a_new_notice_takes_the_signal_from_a_stale_open_record() {
        // A crash can leave a record open after its wait ended. A later
        // wait on the same signal must not show the stale arguments. The
        // stale record stays open, so the daemon still sends its answer.
        let stores = store();
        let signal = "tool_approval:0:0:c";
        let stale = stores
            .record_notice(&notice("a", signal, &json!({"code": "stale"})))
            .unwrap();
        let fresh = stores
            .record_notice(&notice("b", signal, &json!({"code": "fresh"})))
            .unwrap();
        let record = stores.claim_wait(signal, "e1", None).unwrap().unwrap();
        assert_eq!(record.id, fresh);
        let old = stores.approval(stale).unwrap().unwrap();
        assert!(!old.closed);
        assert_eq!(old.signal, None);
        assert_eq!(stores.open_approvals().unwrap().len(), 1);
        assert_eq!(stores.unclosed_approvals().unwrap().len(), 2);
        // Nobody can decide a record with no wait.
        assert!(!stores.set_verdict(stale, Verdict::Approved).unwrap());
    }

    #[test]
    fn a_wait_finds_only_a_record_of_its_own_run() {
        // Each op is its own run. A record of an earlier run must not stand
        // in for a wait of a later run on the same signal.
        let stores = store();
        let signal = "tool_approval:0:0:call_1";
        let id = stores
            .record_notice(&notice("k", signal, &json!({"code": "a"})))
            .unwrap();
        assert_eq!(stores.claim_wait(signal, "e2", Some("cli")).unwrap(), None);
        let record = stores.claim_wait(signal, "e1", None).unwrap().unwrap();
        assert_eq!(record.id, id);
        assert_eq!(record.execution.as_deref(), Some("e1"));
        assert_eq!(record.requester, None, "the other run set no requester");
    }

    #[test]
    fn cut_arguments_stay_marked() {
        let stores = store();
        let args = json!("{\"code\": \"ec");
        let id = stores
            .record_notice(&Notice {
                truncated: true,
                ..notice("k", "tool_approval:0:0:c", &args)
            })
            .unwrap();
        let record = stores.approval(id).unwrap().unwrap();
        assert!(record.truncated);
        assert_eq!(record.arguments, args);
    }

    #[test]
    fn a_wait_with_no_notice_finds_no_record() {
        let stores = store();
        assert_eq!(
            stores
                .claim_wait("tool_approval:3:0:other", "e1", None)
                .unwrap(),
            None
        );
    }

    #[test]
    fn old_closed_records_are_dropped() {
        let stores = store();
        let args = json!({});
        let first = stores
            .record_notice(&notice("first", "tool_approval:0:0:c", &args))
            .unwrap();
        // An open record stays, however old.
        for n in 0..MAX_APPROVALS {
            let id = stores
                .record_notice(&notice(&format!("k{n}"), &format!("s{n}"), &args))
                .unwrap();
            stores.close_approval(id).unwrap();
        }
        assert!(stores.approval(first).unwrap().is_some());
        stores.close_approval(first).unwrap();
        stores
            .record_notice(&notice("last", "s-last", &args))
            .unwrap();
        // The closed record and the oldest closed one after it are gone.
        assert!(stores.approval(first).unwrap().is_none());
        assert!(stores.approval(first + 1).unwrap().is_none());
        assert!(stores.approval(first + 2).unwrap().is_some());
    }

    #[test]
    fn a_version_two_file_gains_the_table() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memory.db");
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch("CREATE TABLE sent_reports (key TEXT PRIMARY KEY);")
                .unwrap();
            conn.pragma_update(None, "user_version", 2).unwrap();
        }
        let stores = SqliteStores::open(&path).unwrap();
        let id = stores
            .record_notice(&notice("k", "s", &json!({"a": 1})))
            .unwrap();
        assert_eq!(stores.approval(id).unwrap().unwrap().tool, "run_code");
    }

    #[test]
    fn a_version_33_file_drops_the_records_that_no_wait_claimed() {
        // Up to version 33 the policy recorded each call before its wait,
        // keyed by the call id. A record that no wait claimed has no
        // signal, so nobody can decide it.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memory.db");
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE approvals (
                    id        INTEGER PRIMARY KEY AUTOINCREMENT,
                    call_id   TEXT NOT NULL,
                    tool      TEXT NOT NULL,
                    arguments TEXT NOT NULL,
                    reason    TEXT NOT NULL,
                    signal    TEXT UNIQUE,
                    requester TEXT,
                    verdict   TEXT,
                    closed    INTEGER NOT NULL DEFAULT 0
                );
                INSERT INTO approvals (call_id, tool, arguments, reason, signal, requester)
                    VALUES ('c1', 'run_code', '{\"a\":1}', 'ask', 'tool_approval:0:0:c1', 'cli');
                INSERT INTO approvals (call_id, tool, arguments, reason)
                    VALUES ('c2', 'run_code', '{}', 'ask');",
            )
            .unwrap();
            conn.pragma_update(None, "user_version", 33).unwrap();
        }
        let stores = SqliteStores::open(&path).unwrap();
        let open = stores.open_approvals().unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].id, 1);
        assert_eq!(open[0].requester.as_deref(), Some("cli"));
        assert!(stores.approval(2).unwrap().is_none());
        // The claimed wait still resolves by its signal.
        let record = stores
            .claim_wait("tool_approval:0:0:c1", "any", None)
            .unwrap()
            .unwrap();
        assert_eq!(record.arguments, json!({"a": 1}));
        // A new notice saves with no call id.
        let id = stores
            .record_notice(&notice("k", "tool_approval:1:0:c3", &json!({})))
            .unwrap();
        assert!(id > 1);
    }
}

/// Stores in a file that another part keeps open, as the tenant database of
/// a fleet (ADR 0017).
mod shared {
    use std::path::Path;

    use autumn_harvest_agent::memory::{EditKey, MemoryStore};
    use serde_json::json;

    use super::{add, entries, now, scope};
    use crate::SqliteStores;

    /// A connection in WAL mode with the checkpoint off, as the fleet opens
    /// a replicated database. It stays open, as the replicator does.
    fn keeper(path: &Path) -> rusqlite::Connection {
        let conn = rusqlite::Connection::open(path).unwrap();
        let mode: String = conn
            .query_row("PRAGMA journal_mode = wal", [], |row| row.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
        conn.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
        // A write opens the WAL, as the identity row of the fleet does. The
        // connection then holds its shared lock, so no other close is last.
        conn.execute_batch("CREATE TABLE keeper (x INTEGER)")
            .unwrap();
        conn
    }

    #[test]
    fn shared_stores_keep_their_rows_and_leave_the_checkpoint_to_the_keeper() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mark.db");
        let keeper = keeper(&path);
        let stores = SqliteStores::open_shared(&path).unwrap();
        // Enough writes to pass the default checkpoint of 1000 pages.
        for n in 0..1_200 {
            stores.mark_sent(&format!("report:{n}")).unwrap();
        }
        now(stores.apply(&scope(), add("Mark drinks tea"), &EditKey::new("k1"))).unwrap();
        drop(stores);
        // Each connection of the stores closed, and none checkpointed.
        let frames: i64 = keeper
            .query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |row| row.get(1))
            .unwrap();
        assert!(
            frames > 1_000,
            "the WAL lost frames to a checkpoint: {frames}"
        );

        let again = SqliteStores::open_shared(&path).unwrap();
        assert_eq!(entries(&again), vec![String::from("Mark drinks tea")]);
        assert!(again.was_sent("report:1199").unwrap());
        drop(keeper);
    }

    /// Regression: the shared connections synced the WAL at each commit
    /// (`synchronous = FULL`). On a Sprite each COMMIT of the fetch log,
    /// the memory samples and the council then took 50 ms to 1.5 s, and
    /// every call behind it waited.
    #[test]
    fn a_shared_call_commits_without_a_sync() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mark.db");
        let keeper = keeper(&path);
        let stores = SqliteStores::open_shared(&path).unwrap();
        let (mode, sync): (String, i64) = stores
            .connected(|conn| {
                let mode = conn.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
                let sync = conn.query_row("PRAGMA synchronous", [], |row| row.get(0))?;
                Ok::<_, rusqlite::Error>((mode, sync))
            })
            .unwrap();
        assert_eq!(mode, "wal");
        // 1 is NORMAL: a sync at each checkpoint, none at a commit.
        assert_eq!(sync, 1);
        drop(keeper);
    }

    /// Regression: each call on the shared file opened a connection, read
    /// the whole schema and started with an empty page cache. A call then
    /// cost 0.5 ms with a warm disk. On a Sprite with a cold disk, a lookup
    /// by key took 282 ms.
    #[test]
    fn a_shared_call_reuses_the_connection_of_the_last_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mark.db");
        let keeper = keeper(&path);
        let stores = SqliteStores::open_shared(&path).unwrap();
        let mark = |n: i64| {
            stores
                .connected(|conn| {
                    let was: i64 = conn.query_row("PRAGMA cache_size", [], |row| row.get(0))?;
                    conn.pragma_update(None, "cache_size", n)?;
                    Ok::<_, rusqlite::Error>(was)
                })
                .unwrap()
        };
        let first = mark(77);
        assert_eq!(mark(78), 77, "the second call got the same connection");
        // A call that fails closes its connection.
        let failed: Result<(), rusqlite::Error> =
            stores.connected(|_| Err(rusqlite::Error::InvalidQuery));
        assert!(failed.is_err());
        assert_eq!(mark(79), first);
        // A write of another connection shows in the kept one.
        assert!(!stores.was_sent("theirs").unwrap());
        keeper
            .execute("INSERT INTO sent_reports (key) VALUES ('theirs')", [])
            .unwrap();
        assert!(stores.was_sent("theirs").unwrap());
        // After the close no connection stays, and a late call still works.
        stores.close_kept();
        assert_eq!(mark(80), first);
        assert_eq!(mark(81), first);
        drop(keeper);
    }

    /// A side thread closes while the main chat goes on. Its close must not
    /// take the kept connection away from the main chat.
    #[cfg(feature = "subthreads")]
    #[test]
    fn a_side_thread_does_not_close_the_connection_of_the_main_chat() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mark.db");
        let keeper = keeper(&path);
        let main = SqliteStores::open_shared(&path).unwrap();
        let stays = || match &*main.source {
            crate::Source::Shared { kept, .. } => kept.stays(),
            crate::Source::Held(_) => false,
        };
        let id = main
            .open_subthread(
                "key",
                None,
                crate::subthreads::Opener::Owner,
                (None, None),
                1,
            )
            .unwrap()
            .id;
        let side = main.for_subthread(id);
        assert!(!side.was_sent("one").unwrap());
        side.close_kept();
        assert!(!main.was_sent("one").unwrap());
        assert!(stays());
        // The main chat closes it for both.
        main.close_kept();
        assert!(!side.was_sent("one").unwrap());
        assert!(!stays());
        drop(keeper);
    }

    /// The kept connection holds no lock between two calls. So the
    /// replication can still empty the WAL.
    #[test]
    fn the_kept_connection_lets_the_keeper_empty_the_wal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mark.db");
        let keeper = keeper(&path);
        let stores = SqliteStores::open_shared(&path).unwrap();
        stores.mark_sent("one").unwrap();
        assert!(stores.was_sent("one").unwrap());
        let busy: i64 = keeper
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))
            .unwrap();
        assert_eq!(busy, 0);
        assert_eq!(
            std::fs::metadata(dir.path().join("mark.db-wal"))
                .unwrap()
                .len(),
            0
        );
        stores.mark_sent("two").unwrap();
        assert!(stores.was_sent("one").unwrap() && stores.was_sent("two").unwrap());
        drop(keeper);
    }

    #[test]
    fn create_shared_makes_a_wal_file_with_the_tables() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mark.db");
        SqliteStores::create_shared(&path).unwrap();
        // A second call keeps the file.
        SqliteStores::create_shared(&path).unwrap();
        let conn = rusqlite::Connection::open(&path).unwrap();
        let mode: String = conn
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
        drop(conn);
        assert!(
            !SqliteStores::open_shared(&path)
                .unwrap()
                .was_sent("x")
                .unwrap()
        );
    }

    #[test]
    fn a_shared_store_does_not_create_its_file() {
        let dir = tempfile::tempdir().unwrap();
        assert!(SqliteStores::open_shared(dir.path().join("none.db")).is_err());
        assert!(!dir.path().join("none.db").exists());
    }

    #[test]
    fn pending_mirror_versions_move_with_their_write_times() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("memory.db");
        drop(SqliteStores::open(&old).unwrap());
        rusqlite::Connection::open(&old)
            .unwrap()
            .execute_batch(
                "INSERT INTO mirror_changes (id, scope, kind, name, text, at_ms) VALUES
                 (7, 'owner', 'idea', 'one', 'first', 123),
                 (8, 'owner', 'idea', 'one', NULL, 456);",
            )
            .unwrap();
        let path = dir.path().join("mark.db");
        let keeper = keeper(&path);
        let stores = SqliteStores::open_shared(&path).unwrap();
        assert!(stores.import(&old).unwrap());
        assert!(stores.holds(&old).unwrap());
        assert!(!stores.import(&old).unwrap());
        let count: i64 = keeper
            .query_row(
                "SELECT count(*) FROM mirror_changes WHERE scope = 'owner' AND kind = 'idea'
                 AND name = 'one' AND ((id = 7 AND text = 'first' AND at_ms = 123)
                 OR (id = 8 AND text IS NULL AND at_ms = 456))",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 2);
    }

    #[test]
    fn the_rows_of_an_old_file_move_into_an_empty_store_once() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("memory.db");
        {
            let stores = SqliteStores::open(&old).unwrap();
            now(stores.apply(&scope(), add("Mark drinks tea"), &EditKey::new("k1"))).unwrap();
            stores.mark_sent("brief:1").unwrap();
            stores
                .record_notice(&crate::approvals::Notice {
                    key: "k",
                    execution: "e1",
                    signal: "tool_approval:0:0:c",
                    tool: "run_code",
                    arguments: &json!({"a": 1}),
                    truncated: false,
                    reason: "ask",
                })
                .unwrap();
        }
        let path = dir.path().join("mark.db");
        let keeper = keeper(&path);
        let stores = SqliteStores::open_shared(&path).unwrap();
        assert!(stores.import(&old).unwrap());
        assert_eq!(entries(&stores), vec![String::from("Mark drinks tea")]);
        assert!(stores.was_sent("brief:1").unwrap());
        assert_eq!(stores.approval(1).unwrap().unwrap().tool, "run_code");
        // The edit key moved too, so a retry changes nothing.
        let retry = now(stores.apply(&scope(), add("Mark drinks tea"), &EditKey::new("k1")));
        assert_eq!(retry.unwrap().entries.len(), 1);
        // A store with rows takes nothing more.
        assert!(!stores.import(&old).unwrap());
        assert_eq!(entries(&stores).len(), 1);
        drop(keeper);
    }

    /// A file with the tables `a` and `b`. `b` refuses a negative value
    /// only when `strict`.
    fn two_tables(path: &Path, strict: bool) -> rusqlite::Connection {
        let check = if strict { "CHECK (x >= 0)" } else { "" };
        let conn = rusqlite::Connection::open(path).unwrap();
        conn.execute_batch(&format!(
            "CREATE TABLE IF NOT EXISTS a (x INTEGER, y TEXT);
             CREATE TABLE IF NOT EXISTS b (x INTEGER {check});"
        ))
        .unwrap();
        conn
    }

    #[test]
    fn named_tables_move_into_empty_tables_once() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("old.db");
        let source = two_tables(&old, true);
        // The columns of the old file are in another order.
        source
            .execute_batch(
                "CREATE TABLE c (y TEXT, x INTEGER);
                 INSERT INTO a VALUES (1, 'one');
                 INSERT INTO b VALUES (2);
                 INSERT INTO c VALUES ('three', 3);",
            )
            .unwrap();
        drop(source);
        let path = dir.path().join("mark.db");
        let keeper = keeper(&path);
        let mut conn = crate::connect_shared(&path).unwrap();
        two_tables(&path, true)
            .execute_batch("CREATE TABLE c (x INTEGER, y TEXT)")
            .unwrap();
        assert!(crate::import_tables(&mut conn, &old, &["a", "b", "c"]).unwrap());
        let row: (i64, String) = conn
            .query_row("SELECT x, y FROM c", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .unwrap();
        assert_eq!(row, (3, String::from("three")));
        assert!(crate::holds_rows(&conn, &old, &["a", "b", "c"]).unwrap());
        // A table with a row takes nothing more.
        assert!(!crate::import_tables(&mut conn, &old, &["a", "b", "c"]).unwrap());
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM a", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 1);
        // A row that changes after the copy no longer matches.
        conn.execute("UPDATE c SET y = 'four'", []).unwrap();
        assert!(!crate::holds_rows(&conn, &old, &["a", "b", "c"]).unwrap());
        assert!(crate::holds_rows(&conn, &old, &["a", "b"]).unwrap());
        drop(conn);
        drop(keeper);
    }

    #[test]
    fn a_failed_copy_moves_no_row() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("old.db");
        two_tables(&old, false)
            .execute_batch("INSERT INTO a VALUES (1, 'one'); INSERT INTO b VALUES (-1);")
            .unwrap();
        let path = dir.path().join("mark.db");
        let keeper = keeper(&path);
        drop(two_tables(&path, true));
        let mut conn = crate::connect_shared(&path).unwrap();
        assert!(crate::import_tables(&mut conn, &old, &["a", "b"]).is_err());
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM a", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 0, "the copy of a stays out");
        // The old file is no longer attached, so a second try can run.
        assert!(crate::import_tables(&mut conn, &old, &["a", "b"]).is_err());
        drop(conn);
        drop(keeper);
    }

    /// How long a test lets a call run before it calls the call stuck.
    const STUCK: std::time::Duration = std::time::Duration::from_secs(3);

    /// Regression: each call on the shared file waited for the call before
    /// it, behind one lock of the stores. On a Sprite one BEGIN IMMEDIATE
    /// waited 1.1 s for the lock of the file, and the calls behind it
    /// waited 2.2 s. Each call has its own connection, and WAL lets a read
    /// run beside a write.
    #[test]
    fn a_shared_call_does_not_wait_for_another_call() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mark.db");
        let keeper = keeper(&path);
        let stores = SqliteStores::open_shared(&path).unwrap();
        stores.mark_sent("before").unwrap();
        let (started, on_start) = std::sync::mpsc::channel();
        let (release, on_release) = std::sync::mpsc::channel::<()>();
        let (answered, on_answer) = std::sync::mpsc::channel();
        let stores = &stores;
        std::thread::scope(|scope| {
            scope.spawn(move || {
                stores
                    .write(|tx| {
                        tx.execute("INSERT INTO sent_reports (key) VALUES ('during')", [])?;
                        started.send(()).unwrap();
                        on_release.recv_timeout(STUCK * 2).ok();
                        Ok(())
                    })
                    .unwrap();
            });
            on_start.recv_timeout(STUCK).unwrap();
            scope.spawn(move || {
                let seen = (stores.was_sent("before"), stores.was_sent("during"));
                answered.send(seen).unwrap();
            });
            let seen = on_answer.recv_timeout(STUCK);
            release.send(()).unwrap();
            let (before, during) = seen.expect("the read waited for the write");
            assert!(before.unwrap());
            assert!(!during.unwrap(), "the read saw a write that did not commit");
        });
        assert!(stores.was_sent("during").unwrap());
        drop(keeper);
    }

    /// The calls on the shared file run side by side, so the reads of one
    /// call take one snapshot. A write that commits in the middle of a read
    /// stays out of it.
    #[test]
    fn a_shared_read_sees_one_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mark.db");
        let keeper = keeper(&path);
        let stores = SqliteStores::open_shared(&path).unwrap();
        stores.mark_sent("first").unwrap();
        let (started, on_start) = std::sync::mpsc::channel();
        let (release, on_release) = std::sync::mpsc::channel::<()>();
        let (wrote, on_write) = std::sync::mpsc::channel();
        let stores = &stores;
        std::thread::scope(|scope| {
            let reader = scope.spawn(move || {
                stores
                    .read(|conn| {
                        let count = |conn: &rusqlite::Connection| {
                            conn.query_row("SELECT COUNT(*) FROM sent_reports", [], |row| {
                                row.get::<_, i64>(0)
                            })
                        };
                        let first = count(conn)?;
                        started.send(()).unwrap();
                        on_release.recv_timeout(STUCK * 2).ok();
                        Ok((first, count(conn)?))
                    })
                    .unwrap()
            });
            on_start.recv_timeout(STUCK).unwrap();
            scope.spawn(move || wrote.send(stores.mark_sent("second")).unwrap());
            let landed = on_write.recv_timeout(STUCK);
            release.send(()).unwrap();
            landed.expect("the write waited for the read").unwrap();
            let (first, second) = reader.join().unwrap();
            assert_eq!((first, second), (1, 1), "the read saw the write land");
        });
        assert!(stores.was_sent("second").unwrap());
        drop(keeper);
    }

    /// Writes from many threads wait for the lock of the file, and each one
    /// lands.
    #[test]
    fn shared_writes_from_many_threads_each_land() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mark.db");
        let keeper = keeper(&path);
        let stores = SqliteStores::open_shared(&path).unwrap();
        std::thread::scope(|scope| {
            for thread in 0..8 {
                let stores = &stores;
                scope.spawn(move || {
                    for n in 0..25 {
                        stores.mark_sent(&format!("{thread}:{n}")).unwrap();
                        assert!(stores.was_sent(&format!("{thread}:{n}")).unwrap());
                    }
                });
            }
        });
        let rows: i64 = keeper
            .query_row("SELECT COUNT(*) FROM sent_reports", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 200);
        drop(keeper);
    }

    #[test]
    fn a_shared_connection_does_not_create_its_file_or_checkpoint() {
        let dir = tempfile::tempdir().unwrap();
        assert!(crate::connect_shared(&dir.path().join("none.db")).is_err());
        assert!(!dir.path().join("none.db").exists());
        let path = dir.path().join("mark.db");
        let keeper = keeper(&path);
        let conn = crate::connect_shared(&path).unwrap();
        let pages: i64 = conn
            .query_row("PRAGMA wal_autocheckpoint", [], |row| row.get(0))
            .unwrap();
        assert_eq!(pages, 0);
        let keeps = conn
            .db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE)
            .unwrap();
        assert!(keeps, "a close does not checkpoint");
        drop(conn);
        drop(keeper);
    }

    #[test]
    fn an_import_from_a_newer_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("memory.db");
        let conn = rusqlite::Connection::open(&old).unwrap();
        conn.pragma_update(None, "user_version", crate::SCHEMA_VERSION + 1)
            .unwrap();
        drop(conn);
        let stores = SqliteStores::open_in_memory().unwrap();
        assert!(stores.import(&old).is_err());
    }
}

/// A write of `memory.db` creates and deletes no file. A rollback journal
/// does both at each write. On a Sprite each file operation can stall, and
/// one INSERT once held the connection for 180 s.
#[test]
fn a_store_file_is_in_wal_mode_and_a_write_creates_no_journal() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let stores = SqliteStores::open(&path).unwrap();
    stores
        .record_memory_sample(&super::memory_health::Sample::default())
        .unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    let mode: String = conn
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    assert!(!dir.path().join("memory.db-journal").exists());
    drop(conn);
    drop(stores);
    // The last close folds the WAL into the file, so a copy of the file
    // alone holds every row.
    assert!(!dir.path().join("memory.db-wal").exists());
    let stores = SqliteStores::open(&path).unwrap();
    assert_eq!(stores.memory_samples(10).unwrap().len(), 1);
}

/// A start on a current file writes nothing. The schema version write was
/// a write transaction at each start.
#[test]
fn opening_a_current_store_file_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let first = SqliteStores::open(&path).unwrap();
    let watcher = rusqlite::Connection::open(&path).unwrap();
    let version = |conn: &rusqlite::Connection| -> i64 {
        conn.query_row("PRAGMA data_version", [], |row| row.get(0))
            .unwrap()
    };
    let before = version(&watcher);
    let again = SqliteStores::open(&path).unwrap();
    assert_eq!(version(&watcher), before);
    drop((first, again));
}

#[test]
fn a_lock_that_does_not_come_is_busy_and_another_failure_is_not() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("busy.db");
    let first = rusqlite::Connection::open(&db).unwrap();
    first
        .execute_batch("PRAGMA journal_mode = wal; BEGIN IMMEDIATE")
        .unwrap();
    let second = rusqlite::Connection::open(&db).unwrap();
    second.busy_timeout(std::time::Duration::ZERO).unwrap();
    let busy = second.execute_batch("BEGIN IMMEDIATE").unwrap_err();
    assert!(crate::is_busy(&busy));
    assert!(!crate::is_busy(&rusqlite::Error::QueryReturnedNoRows));
}

#[test]
fn a_whole_entry_leaves_and_the_longer_one_that_holds_its_text_stays() {
    let store = SqliteStores::open_in_memory().unwrap();
    let (short, long) = ("Mark likes tea", "Mark likes tea with a cat");
    for (key, text) in [("k1", long), ("k2", short)] {
        now(store.apply(&scope(), add(text), &EditKey::new(key))).unwrap();
    }
    // The engine cannot tell the two apart by this text.
    assert!(now(store.apply(&scope(), remove(short), &EditKey::new("k3"))).is_err());
    let key = EditKey::new("k4");
    for _ in 0..2 {
        // The second call has the key of the first, and changes nothing.
        store.remove_whole(&scope(), "memory", short, &key).unwrap();
        assert_eq!(entries(&store), [long]);
    }
    let part = store.remove_whole(&scope(), "memory", "Mark likes", &EditKey::new("k5"));
    assert!(part.is_err());
    assert_eq!(entries(&store), [long]);
}

fn replace(old: &str, text: &str) -> MemoryOp {
    MemoryOp::Replace {
        block: String::from("memory"),
        old: String::from(old),
        text: String::from(text),
    }
}

/// Applies `op` as a tracked edit under `key`. Returns its undo.
fn tracked(store: &SqliteStores, op: MemoryOp, key: &str) -> Option<MemoryUndo> {
    let labels = BTreeSet::from([String::from("outside")]);
    now(store.apply_tracked(&scope(), op, &EditKey::new(key), &labels))
        .unwrap()
        .undo
}

/// Takes the edit `writer` back under the key `u-<writer>`.
fn undo(store: &SqliteStores, undo: &MemoryUndo, writer: &str) -> MemoryUndone {
    let key = EditKey::new(format!("u-{writer}"));
    now(store.undo_edit(&scope(), undo, &EditKey::new(writer), &key)).unwrap()
}

#[test]
fn an_undo_of_each_memory_edit_puts_the_blocks_back() {
    let store = SqliteStores::open_in_memory().unwrap();
    assert!(store.compensates());
    tracked(&store, add("tea"), "k0").unwrap();
    tracked(&store, add("rain"), "k1").unwrap();
    let edits = [add("snow"), replace("tea", "coffee"), remove("tea")];
    for (n, op) in edits.into_iter().enumerate() {
        let before = now(MemoryStore::load(&store, &scope())).unwrap();
        let key = format!("e{n}");
        let token = tracked(&store, op, &key).unwrap();
        assert_ne!(now(MemoryStore::load(&store, &scope())).unwrap(), before);
        assert_eq!(undo(&store, &token, &key), MemoryUndone::Restored);
        // The text, the labels, the writers and the places are back.
        assert_eq!(now(MemoryStore::load(&store, &scope())).unwrap(), before);
        // A retry answers the same, and changes nothing.
        now(store.apply(&scope(), add("later"), &EditKey::new(format!("l{n}")))).unwrap();
        let after = entries(&store);
        assert_eq!(undo(&store, &token, &key), MemoryUndone::Restored);
        assert_eq!(entries(&store), after);
        now(store.apply(&scope(), remove("later"), &EditKey::new(format!("m{n}")))).unwrap();
    }
}

#[test]
fn a_retried_add_gives_its_undo_again_and_an_untracked_one_gives_none() {
    let store = SqliteStores::open_in_memory().unwrap();
    let first = tracked(&store, add("tea"), "k1");
    assert_eq!(first.as_ref().unwrap().change, MemoryChange::Appended);
    assert_eq!(tracked(&store, add("tea"), "k1"), first);
    let same = tracked(&store, add("tea"), "k2").unwrap();
    assert_eq!(same.change, MemoryChange::Unchanged);
    assert_eq!(tracked(&store, add("tea"), "k2").unwrap(), same);
    // The undo of an add that found its text there leaves the text.
    assert_eq!(undo(&store, &same, "k2"), MemoryUndone::AlreadyRestored);
    assert_eq!(entries(&store), ["tea"]);
    // A key of an older build tells no change, so the call keeps no token.
    now(store.apply(&scope(), add("rain"), &EditKey::new("k3"))).unwrap();
    assert_eq!(tracked(&store, add("rain"), "k3"), None);
}

/// A clear erases the memory for good, so no undo brings its text back.
#[test]
fn an_undo_after_a_clear_brings_no_text_back() {
    let store = SqliteStores::open_in_memory().unwrap();
    tracked(&store, add("secret"), "k0").unwrap();
    tracked(&store, add("other secret two"), "k1").unwrap();
    let removed = tracked(&store, remove("other"), "k2").unwrap();
    let replaced = tracked(&store, replace("secret", "plain"), "k3").unwrap();
    now(MemoryStore::clear(&store, &scope())).unwrap();
    assert_eq!(undo(&store, &removed, "k2"), MemoryUndone::Conflict);
    assert_eq!(undo(&store, &replaced, "k3"), MemoryUndone::Conflict);
    assert_eq!(undo(&store, &removed, "k2"), MemoryUndone::Conflict);
    assert_eq!(entries(&store), Vec::<String>::new());
}

#[test]
fn a_version_43_file_keeps_its_edit_keys() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let store = SqliteStores::open(&path).unwrap();
    now(store.apply(&scope(), add("tea"), &EditKey::new("k1"))).unwrap();
    drop(store);
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch("ALTER TABLE memory_edits DROP COLUMN outcome; PRAGMA user_version = 43;")
        .unwrap();
    drop(conn);
    let store = SqliteStores::open(&path).unwrap();
    assert_eq!(tracked(&store, add("tea"), "k1"), None);
    let token = tracked(&store, add("rain"), "k2").unwrap();
    assert_eq!(undo(&store, &token, "k2"), MemoryUndone::Restored);
    assert_eq!(entries(&store), ["tea"]);
}
