//! The counts of the fetch log come from one walk of the window, with no
//! sort (ADR `sql-profiling`).
//!
//! The `fetches` view of `run_log` reads them. They once came from three
//! statements, which walked the same rows three times and sorted them.
//!
//! This file holds one test. It reads the counters of the global SQL
//! profiler, so no other read of this binary may run beside it.

use littleguy_stores::SqliteStores;
use littleguy_stores::fetch_log::Fetch;
use littleguy_stores::sql_profile::{DbName, global};

/// The rows of the log.
const ROWS: i64 = 600;

#[test]
fn the_counts_walk_the_window_once() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let stores = SqliteStores::open(dir.path().join("memory.db"))?;
    for n in 0..ROWS {
        stores.record_fetch(&Fetch {
            at_ms: n,
            host: format!("host-{}.example", n % 40),
            thin: (n % 10 == 0).then(|| String::from("empty_root")),
        })?;
    }
    global().reset();
    let stats = stores.fetch_stats(100, 3)?;
    assert_eq!((stats.total, stats.thin), (500, 50));
    assert_eq!(stats.reasons, [(String::from("empty_root"), 50)]);
    assert_eq!(stats.hosts.len(), 3);
    let read: Vec<_> = global()
        .snapshot()
        .statements
        .into_iter()
        .filter(|stat| stat.db == DbName::Stores && stat.sql.contains("fetch_log"))
        .collect();
    let runs: u64 = read.iter().map(|stat| stat.runs).sum();
    let sorts: u64 = read.iter().map(|stat| stat.counters.sorts).sum();
    assert_eq!((runs, sorts), (1, 0), "{read:#?}");
    Ok(())
}
