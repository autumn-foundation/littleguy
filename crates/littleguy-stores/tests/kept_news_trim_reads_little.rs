//! The trim of the kept news finds the oldest row to keep by its key, and
//! deletes the rows before it (ADR `sql-profiling`).
//!
//! Each op settles the kept news, and each settle trims the rows to the
//! cap of the store. A trim that asks for each row whether it is among
//! the newest builds the list of the newest, and then scans the whole
//! table against it. At the cap, that is more than twice the work of the
//! read of the rows, at every op of an owner who does not open the web
//! chat.
//!
//! This file holds one test. It reads the counters of the global SQL
//! profiler, so no other read of this binary may run beside it.

use littleguy_stores::SqliteStores;
use littleguy_stores::seen::{MAX_KEPT, NewsPlan, SeenMark};
use littleguy_stores::sql_profile::{DbName, global};

/// The most VM steps that one trim at the cap may take: one walk of the
/// newest keys to the oldest one to keep, and a search before it.
const MAX_TRIM_VM_STEPS: u64 = 3 * 500;

#[test]
fn the_trim_of_the_kept_news_reads_little() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let stores = SqliteStores::open(dir.path().join("memory.db"))?;
    for n in 0..MAX_KEPT.cast_unsigned() {
        stores.settle_news(None, |_, _| NewsPlan {
            keep: vec![(
                SeenMark {
                    turns: n,
                    tail: vec![n],
                },
                format!("News {n}."),
            )],
            drop: Vec::new(),
        })?;
    }
    // Only a settle that adds a row at the cap trims
    // (`kept_news_settle_skips_the_trim`).
    global().reset();
    stores.settle_news(None, |_, kept| {
        assert_eq!(kept.len(), 500, "the store holds the cap");
        NewsPlan {
            keep: vec![(
                SeenMark {
                    turns: 500,
                    tail: vec![500],
                },
                String::from("News 500."),
            )],
            drop: Vec::new(),
        }
    })?;
    let trim: Vec<_> = global()
        .snapshot()
        .statements
        .into_iter()
        .filter(|stat| stat.db == DbName::Stores && stat.sql.starts_with("DELETE FROM kept_news"))
        .collect();
    let steps: u64 = trim.iter().map(|stat| stat.counters.vm_steps).sum();
    assert_eq!(trim.len(), 1, "one trim runs: {trim:?}");
    assert!(
        steps <= MAX_TRIM_VM_STEPS,
        "the trim of {MAX_KEPT} rows took {steps} VM steps"
    );
    assert_eq!(stores.kept_news()?.len(), 500, "the trim keeps the cap");
    Ok(())
}
