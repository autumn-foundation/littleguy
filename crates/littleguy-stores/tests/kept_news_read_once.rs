//! The store reads the kept news rows once for each version of the rows
//! (ADR `sql-profiling`).
//!
//! The loop settles the kept news before and after the drive of each op.
//! Each op moves the thread, so the key of the settle moves, and the settle
//! reads every row again. Most ops keep no news, so the rows stay the same.
//! At 3,200 turns that read was 91.3% of the VM steps of the sent messages
//! (`docs/sql-profiles/kept-news-read-once`).
//!
//! An id grows and never comes back, and no write changes a row. So two
//! states with the same count and the same largest id hold the same rows
//! (`formal/verus/src/news_trim.rs`). The store keeps the rows of its last
//! read, and serves them again while the count and the largest id stay.
//!
//! This file holds one test. It reads the counters of the global SQL
//! profiler, so no other read of this binary may run beside it.

use littleguy_stores::SqliteStores;
use littleguy_stores::seen::{KeptNews, MAX_KEPT, NewsPlan, SeenMark};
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

/// The rows of the file at `path`, read by stores that have read nothing
/// before.
fn fresh(path: &std::path::Path) -> Result<Vec<KeptNews>, Box<dyn std::error::Error>> {
    Ok(SqliteStores::open(path)?.kept_news()?)
}

#[test]
fn the_rows_of_one_version_are_read_once() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("memory.db");
    let stores = SqliteStores::open(&path)?;
    for n in 0..MAX_KEPT.cast_unsigned() {
        stores.settle_news(None, |_, _| one_row(n))?;
    }
    let all = fresh(&path)?;
    global().reset();
    // The settle after an op reads the rows.
    stores.settle_news_keyed(String::from("thread 1"), |_, _, kept| {
        assert_eq!(kept, all.as_slice(), "the settle sees the rows of the file");
        NewsPlan::default()
    })?;
    assert_eq!(reads(), 1, "the first settle reads the rows");
    // The next op moves the thread, and the rows stay.
    stores.settle_news_keyed(String::from("thread 2"), |_, _, kept| {
        assert_eq!(kept, all.as_slice(), "a new key sees the same rows");
        NewsPlan::default()
    })?;
    assert_eq!(reads(), 1, "a new key with the same rows reads no row");
    // A new mark moves no row.
    stores.mark_seen(&SeenMark {
        turns: 3,
        tail: vec![3],
    })?;
    stores.settle_news_keyed(String::from("thread 2"), |_, mark, kept| {
        assert_eq!(
            mark.map(|mark| mark.turns),
            Some(3),
            "the settle sees the mark"
        );
        assert_eq!(kept, all.as_slice(), "a new mark keeps the rows");
        NewsPlan::default()
    })?;
    assert_eq!(stores.kept_news()?, all, "the page sees the same rows");
    assert_eq!(reads(), 1, "a new mark and a page read no row");
    // A settle that drops a row moves the count, so the next one reads.
    let dropped = all[7].id;
    stores.settle_news(None, |_, kept| {
        assert_eq!(kept, all.as_slice(), "the drop sees the rows of the file");
        NewsPlan {
            keep: Vec::new(),
            drop: vec![dropped],
        }
    })?;
    assert_eq!(reads(), 1, "the drop plans on the rows that it read before");
    let left = fresh(&path)?;
    global().reset();
    stores.settle_news_keyed(String::from("thread 3"), |_, _, kept| {
        assert_eq!(kept, left.as_slice(), "the dropped row is gone");
        NewsPlan::default()
    })?;
    assert_eq!(reads(), 1, "a dropped row reads the rows again");
    // Other stores on the file drop a row and keep a new one. The count
    // stays, and the largest id moves.
    let other = SqliteStores::open(&path)?;
    other.settle_news(None, |_, kept| {
        let mut plan = one_row(9_999);
        plan.drop.push(kept[0].id);
        plan
    })?;
    let moved = fresh(&path)?;
    assert_eq!(moved.len(), left.len(), "the other write keeps the count");
    global().reset();
    stores.settle_news_keyed(String::from("thread 3"), |_, _, kept| {
        assert_eq!(kept, moved.as_slice(), "the settle sees the other write");
        NewsPlan::default()
    })?;
    assert_eq!(reads(), 1, "a new largest id reads the rows again");
    Ok(())
}
