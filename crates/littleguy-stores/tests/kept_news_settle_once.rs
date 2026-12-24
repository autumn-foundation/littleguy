//! A keyed settle of the kept news reads the rows once for one key and one
//! version (ADR `sql-profiling`).
//!
//! The loop settles the kept news before and after the drive of each op.
//! With no tick between, the settle after one op and the settle before the
//! next see the same thread, the same mark and the same rows. The plan is a
//! function of those three, so the second settle changes nothing. At the
//! cap, each read of the rows was 3,007 VM steps, most of the SQL of each
//! sent message (`docs/sql-profiles/kept-news-settle-once`).
//!
//! This file holds one test. It reads the counters of the global SQL
//! profiler, so no other read of this binary may run beside it.

use littleguy_stores::SqliteStores;
use littleguy_stores::seen::{MAX_KEPT, NewsPlan, SeenMark};
use littleguy_stores::sql_profile::{DbName, global};

/// A plan that keeps one row for turn `n`.
fn one_row(n: u64) -> NewsPlan {
    NewsPlan {
        keep: vec![(
            SeenMark {
                turns: n,
                tail: vec![n],
            },
            format!("News {n}."),
        )],
        drop: Vec::new(),
    }
}

/// The runs of the read of every kept row since the last reset of the
/// profiler.
fn reads() -> u64 {
    global()
        .snapshot()
        .statements
        .into_iter()
        .filter(|stat| {
            stat.db == DbName::Stores
                && stat
                    .sql
                    .starts_with("SELECT id, turns, tail, text FROM kept_news")
        })
        .map(|stat| stat.runs)
        .sum()
}

#[test]
fn a_settle_with_the_same_key_and_version_reads_no_row() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let stores = SqliteStores::open(dir.path().join("memory.db"))?;
    for n in 0..MAX_KEPT.cast_unsigned() {
        stores.settle_news(None, |_, _| one_row(n))?;
    }
    global().reset();
    // The settle after an op reads the rows and plans nothing.
    stores.settle_news_keyed(String::from("thread 1"), |_, _, kept| {
        assert_eq!(kept.len(), 500, "the store holds the cap");
        NewsPlan::default()
    })?;
    assert_eq!(reads(), 1, "the first settle of a key reads the rows");
    // The settle before the next op sees the same thread.
    stores.settle_news_keyed(String::from("thread 1"), |_, _, _| {
        panic!("the same key and version run no plan")
    })?;
    assert_eq!(reads(), 1, "the same key and version read no row");
    // A new thread runs its plan on the rows of the last read, since the
    // rows stay (`tests/kept_news_read_once.rs`).
    stores.settle_news_keyed(String::from("thread 2"), |_, _, _| NewsPlan::default())?;
    assert_eq!(reads(), 1, "a new key with the same rows reads no row");
    // A new mark moves the version, so the same thread runs its plan again.
    stores.mark_seen(&SeenMark {
        turns: 3,
        tail: vec![3],
    })?;
    let mut ran = false;
    stores.settle_news_keyed(String::from("thread 2"), |_, _, _| {
        ran = true;
        NewsPlan::default()
    })?;
    assert!(ran, "a new mark runs the plan");
    assert_eq!(reads(), 1, "a new mark moves no row");
    // A settle that drops a row moves the version.
    stores.settle_news(None, |_, kept| NewsPlan {
        keep: Vec::new(),
        drop: vec![kept[7].id],
    })?;
    stores.settle_news_keyed(String::from("thread 2"), |_, _, kept| {
        assert_eq!(kept.len(), 499, "the dropped row is gone");
        NewsPlan::default()
    })?;
    assert_eq!(reads(), 2, "a dropped row reads the rows");
    Ok(())
}
