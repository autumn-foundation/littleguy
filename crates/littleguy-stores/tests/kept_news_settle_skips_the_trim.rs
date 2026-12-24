//! A settle of the kept news trims the rows only when they can pass the
//! cap (ADR `sql-profiling`).
//!
//! Each op settles the kept news. Only a settle that adds rows can pass
//! the cap, and the settle reads every row before its plan, so it knows
//! the count. An op with no news adds no row. At the cap, the trim walks
//! the newest 500 keys to find that no row goes. That walk was a quarter
//! of the SQL of each sent message (`docs/sql-profiles/kept-news-trim-skip`).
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

/// The runs of the trim since the last reset of the profiler.
fn trims() -> u64 {
    global()
        .snapshot()
        .statements
        .into_iter()
        .filter(|stat| {
            stat.db == DbName::Stores && stat.sql.starts_with("DELETE FROM kept_news WHERE id <")
        })
        .map(|stat| stat.runs)
        .sum()
}

#[test]
fn a_settle_with_no_new_row_skips_the_trim() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let stores = SqliteStores::open(dir.path().join("memory.db"))?;
    let cap = MAX_KEPT.cast_unsigned();
    for n in 0..cap {
        stores.settle_news(None, |_, _| one_row(n))?;
    }
    // At the cap, an op with no news and a mark that drops a row trim
    // nothing.
    global().reset();
    stores.settle_news(None, |_, kept| {
        assert_eq!(kept.len(), 500, "the store holds the cap");
        NewsPlan::default()
    })?;
    stores.settle_news(None, |_, kept| NewsPlan {
        keep: Vec::new(),
        drop: vec![kept[0].id],
    })?;
    assert_eq!(trims(), 0, "a settle that adds no row runs no trim");
    // Under the cap, a new row fits, so the settle trims nothing.
    stores.settle_news(None, |_, _| one_row(cap))?;
    assert_eq!(trims(), 0, "a row that fits under the cap runs no trim");
    // At the cap, a new row can pass it, so the trim runs and drops the
    // oldest row.
    global().reset();
    stores.settle_news(None, |_, _| one_row(cap + 1))?;
    assert_eq!(trims(), 1, "a row past the cap runs the trim");
    let kept = stores.kept_news()?;
    assert_eq!(kept.len(), 500, "the trim keeps the cap");
    assert_eq!(kept[0].text, "News 2.", "the oldest row goes");
    Ok(())
}
