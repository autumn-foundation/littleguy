//! The log of the pages that `web_fetch` read, and which came back thin
//! (ADR 0063).
//!
//! `web_fetch` runs no JavaScript. A page that a script builds answers 200
//! with almost no text, so the run log counts it as a success. This log
//! keeps one row per page: when, the host, and the reason it was thin. The
//! counts say whether littleguy needs a browser. A row holds no path, no
//! query and no page text.

use std::collections::HashMap;

use autumn_harvest_agent::AgentError;
use rusqlite::{Connection, params};

use super::SqliteStores;
use super::gate_log::Reach;

/// The most rows that the log keeps. Older rows go.
pub const MAX_FETCHES: i64 = 5_000;

/// One page that a fetch read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fetch {
    /// When the page came back, in epoch milliseconds.
    pub at_ms: i64,
    /// The host of the final URL, after each redirect.
    pub host: String,
    /// Why the page was thin, such as `empty_root`. `None` for a full page.
    pub thin: Option<String>,
}

/// The counts of the fetches in a window.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FetchStats {
    /// Every page read.
    pub total: u64,
    /// The pages that came back thin.
    pub thin: u64,
    /// The thin pages per reason, most first.
    pub reasons: Vec<(String, u64)>,
    /// The hosts with the most thin pages, most first.
    pub hosts: Vec<(String, u64)>,
}

impl SqliteStores {
    /// Records one page, and keeps the newest [`MAX_FETCHES`].
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn record_fetch(&self, fetch: &Fetch) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO fetch_log (at_ms, host, thin) VALUES (?1, ?2, ?3)",
                params![fetch.at_ms, fetch.host, fetch.thin],
            )?;
            tx.execute(
                "DELETE FROM fetch_log WHERE id <= (SELECT MAX(id) FROM fetch_log) - ?1",
                params![MAX_FETCHES],
            )?;
            Ok(())
        })
    }

    /// The counts of the pages read at or after `since_ms`, with at most
    /// `top` hosts.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn fetch_stats(&self, since_ms: i64, top: u32) -> Result<FetchStats, AgentError> {
        let FetchReads { hosts, reasons } = self.fetch_reads(since_ms)?;
        let total = hosts.iter().map(|host| host.pages).sum();
        let thin = hosts.iter().map(|host| host.thin).sum();
        let mut hosts: Vec<(String, u64)> = hosts
            .into_iter()
            .filter(|host| host.thin > 0)
            .map(|host| (host.host, host.thin))
            .collect();
        most_first(&mut hosts);
        hosts.truncate(usize::try_from(top).unwrap_or(usize::MAX));
        Ok(FetchStats {
            total,
            thin,
            reasons,
            hosts,
        })
    }
}

/// The pages of one host in a window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostCount {
    /// The host of the final URL.
    pub host: String,
    /// The pages read.
    pub pages: u64,
    /// The pages that came back thin.
    pub thin: u64,
    /// The newest page, in epoch milliseconds.
    pub last_ms: i64,
}

/// The pages of a window: host by host, and the thin ones by reason.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FetchReads {
    /// The pages of each host, by host name.
    pub hosts: Vec<HostCount>,
    /// The thin pages per reason, most first.
    pub reasons: Vec<(String, u64)>,
}

impl SqliteStores {
    /// The pages read at or after `since_ms`, from one walk of the window
    /// (ADR `the-owner-sees-what-the-assistant-reads`). The log holds at
    /// most [`MAX_FETCHES`] rows, so the lists stay short.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn fetch_reads(&self, since_ms: i64) -> Result<FetchReads, AgentError> {
        self.read(|conn| Ok(count_window(conn, since_ms)?))
    }

    /// The pages of each host read at or after `since_ms`, by host name
    /// (ADR `the-owner-sees-what-the-assistant-reads`). The log holds at
    /// most [`MAX_FETCHES`] rows, so the list stays short.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn fetch_hosts(&self, since_ms: i64) -> Result<Vec<HostCount>, AgentError> {
        Ok(self.fetch_reads(since_ms)?.hosts)
    }

    /// How far back the log reaches: its rows and the time of its oldest
    /// row. The log keeps the newest [`MAX_FETCHES`] rows, so a full log
    /// whose oldest row is in a window lost the older rows of it.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn fetch_log_reach(&self) -> Result<Reach, AgentError> {
        self.read(|conn| {
            // The ids rise with no gap, and a trim removes the lowest. So
            // the two ends of the ids give the rows with no scan.
            let reach = conn.query_row(
                "SELECT at_ms, (SELECT max(id) FROM fetch_log) - id + 1 FROM fetch_log \
                 WHERE id = (SELECT min(id) FROM fetch_log)",
                [],
                |row| {
                    Ok(Reach {
                        oldest_ms: row.get(0)?,
                        rows: count(row.get(1)?),
                    })
                },
            );
            match reach {
                Ok(reach) => Ok(reach),
                Err(rusqlite::Error::QueryReturnedNoRows) => Ok(Reach::default()),
                Err(error) => Err(error.into()),
            }
        })
    }
}

/// Counts the pages at or after `since_ms` in one walk.
///
/// SQLite groups with a sort of every row, once for the hosts and once more
/// for the reasons. A map needs no sort of the rows, so the walk hands back
/// each row and the counts grow here (ADR `sql-profiling`).
fn count_window(conn: &Connection, since_ms: i64) -> rusqlite::Result<FetchReads> {
    let mut statement =
        conn.prepare("SELECT host, thin, at_ms FROM fetch_log WHERE at_ms >= ?1")?;
    let mut rows = statement.query(params![since_ms])?;
    let mut hosts: HashMap<String, HostCount> = HashMap::new();
    let mut reasons: HashMap<String, u64> = HashMap::new();
    while let Some(row) = rows.next()? {
        // Most rows name a host that an earlier row named, so only a new
        // name takes a copy.
        let host = row.get_ref(0)?.as_str()?;
        let reason = row.get_ref(1)?.as_str_or_null()?;
        let at_ms = row.get(2)?;
        let (page, thin) = (1, u64::from(reason.is_some()));
        if let Some(count) = hosts.get_mut(host) {
            count.pages += page;
            count.thin += thin;
            count.last_ms = count.last_ms.max(at_ms);
        } else {
            hosts.insert(
                host.to_owned(),
                HostCount {
                    host: host.to_owned(),
                    pages: page,
                    thin,
                    last_ms: at_ms,
                },
            );
        }
        if let Some(reason) = reason {
            if let Some(count) = reasons.get_mut(reason) {
                *count += 1;
            } else {
                reasons.insert(reason.to_owned(), 1);
            }
        }
    }
    let mut hosts: Vec<HostCount> = hosts.into_values().collect();
    hosts.sort_unstable_by(|a, b| a.host.cmp(&b.host));
    let mut reasons: Vec<(String, u64)> = reasons.into_iter().collect();
    most_first(&mut reasons);
    Ok(FetchReads { hosts, reasons })
}

/// Sorts `counts` by the count, most first, then by name.
fn most_first(counts: &mut [(String, u64)]) {
    counts.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
}

/// A SQLite count, which is never negative.
fn count(n: i64) -> u64 {
    u64::try_from(n).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    /// The hosts of the window as SQLite groups them.
    fn grouped_hosts(conn: &Connection, since_ms: i64) -> Vec<HostCount> {
        conn.prepare(
            "SELECT host, count(*), count(thin), max(at_ms) FROM fetch_log \
             WHERE at_ms >= ?1 GROUP BY host ORDER BY host",
        )
        .unwrap()
        .query_map(params![since_ms], |row| {
            Ok(HostCount {
                host: row.get(0)?,
                pages: count(row.get(1)?),
                thin: count(row.get(2)?),
                last_ms: row.get(3)?,
            })
        })
        .unwrap()
        .map(Result::unwrap)
        .collect()
    }

    /// The thin pages of the window by reason, as SQLite groups them.
    fn grouped_reasons(conn: &Connection, since_ms: i64) -> Vec<(String, u64)> {
        conn.prepare(
            "SELECT thin, count(*) AS n FROM fetch_log WHERE at_ms >= ?1 AND thin IS NOT NULL \
             GROUP BY thin ORDER BY n DESC, thin",
        )
        .unwrap()
        .query_map(params![since_ms], |row| {
            Ok((row.get(0)?, count(row.get(1)?)))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect()
    }

    proptest! {
        /// The names hold an empty one, two cases of one letter and one past
        /// ASCII, so the order of the names is the byte order of SQLite. The
        /// times repeat, come in any order and sit on the edge of the window.
        #[test]
        fn the_walk_counts_as_sqlite_groups(
            rows in proptest::collection::vec(
                (0_i64..12, "[abBé]{0,2}", proptest::option::of("[xXé]{0,1}")),
                0..60,
            ),
            since_ms in 0_i64..14,
        ) {
            let conn = Connection::open_in_memory().unwrap();
            conn.execute_batch(
                "CREATE TABLE fetch_log (id INTEGER PRIMARY KEY, at_ms INTEGER NOT NULL, \
                 host TEXT NOT NULL, thin TEXT);
                 CREATE INDEX fetch_log_at ON fetch_log (at_ms);",
            )
            .unwrap();
            for (at_ms, host, thin) in &rows {
                conn.execute(
                    "INSERT INTO fetch_log (at_ms, host, thin) VALUES (?1, ?2, ?3)",
                    params![at_ms, host, thin],
                )
                .unwrap();
            }
            let read = count_window(&conn, since_ms).unwrap();
            prop_assert_eq!(read.hosts, grouped_hosts(&conn, since_ms));
            prop_assert_eq!(read.reasons, grouped_reasons(&conn, since_ms));
        }
    }

    fn fetch(at_ms: i64, host: &str, thin: Option<&str>) -> Fetch {
        Fetch {
            at_ms,
            host: host.to_owned(),
            thin: thin.map(str::to_owned),
        }
    }

    #[test]
    fn stats_count_the_window_by_reason_and_host() {
        let stores = SqliteStores::open_in_memory().unwrap();
        for row in [
            fetch(5, "old.example", Some("empty_root")),
            fetch(10, "arxiv.org", None),
            fetch(11, "notion.site", Some("empty_root")),
            fetch(12, "notion.site", Some("js_notice")),
            fetch(13, "app.example", Some("empty_root")),
            fetch(14, "news.ycombinator.com", None),
        ] {
            stores.record_fetch(&row).unwrap();
        }
        let stats = stores.fetch_stats(10, 1).unwrap();
        assert_eq!(stats.total, 5);
        assert_eq!(stats.thin, 3);
        assert_eq!(
            stats.reasons,
            [
                (String::from("empty_root"), 2),
                (String::from("js_notice"), 1)
            ]
        );
        assert_eq!(stats.hosts, [(String::from("notion.site"), 2)]);
    }

    #[test]
    fn an_empty_window_counts_nothing() {
        let stores = SqliteStores::open_in_memory().unwrap();
        stores.record_fetch(&fetch(1, "a.example", None)).unwrap();
        assert_eq!(stores.fetch_stats(2, 5).unwrap(), FetchStats::default());
    }

    #[test]
    fn the_log_keeps_its_size() {
        let stores = SqliteStores::open_in_memory().unwrap();
        for n in 0..=MAX_FETCHES {
            stores.record_fetch(&fetch(n, "a.example", None)).unwrap();
        }
        let stats = stores.fetch_stats(0, 1).unwrap();
        assert_eq!(stats.total, u64::try_from(MAX_FETCHES).unwrap());
        assert_eq!(
            stores.fetch_stats(1, 1).unwrap().total,
            stats.total,
            "row 0 went"
        );
    }

    #[test]
    fn hosts_count_the_pages_of_the_window_by_host() {
        let stores = SqliteStores::open_in_memory().unwrap();
        for row in [
            fetch(5, "notion.site", Some("empty_root")),
            fetch(10, "arxiv.org", None),
            fetch(11, "notion.site", Some("empty_root")),
            fetch(12, "notion.site", None),
            fetch(14, "arxiv.org", None),
        ] {
            stores.record_fetch(&row).unwrap();
        }
        assert_eq!(
            stores.fetch_hosts(10).unwrap(),
            [
                HostCount {
                    host: String::from("arxiv.org"),
                    pages: 2,
                    thin: 0,
                    last_ms: 14,
                },
                HostCount {
                    host: String::from("notion.site"),
                    pages: 2,
                    thin: 1,
                    last_ms: 12,
                },
            ]
        );
        assert_eq!(stores.fetch_hosts(15).unwrap(), Vec::new());
    }

    #[test]
    fn the_reach_follows_the_trim() {
        let stores = SqliteStores::open_in_memory().unwrap();
        assert_eq!(stores.fetch_log_reach().unwrap(), Reach::default());
        for n in 0..=MAX_FETCHES {
            stores.record_fetch(&fetch(n, "a.example", None)).unwrap();
        }
        assert_eq!(
            stores.fetch_log_reach().unwrap(),
            Reach {
                rows: u64::try_from(MAX_FETCHES).unwrap(),
                oldest_ms: Some(1),
            }
        );
    }
}
