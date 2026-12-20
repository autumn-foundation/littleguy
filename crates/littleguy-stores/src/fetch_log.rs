//! The log of the pages that `web_fetch` read, and which came back thin
//! (ADR 0063).
//!
//! `web_fetch` runs no JavaScript. A page that a script builds answers 200
//! with almost no text, so the run log counts it as a success. This log
//! keeps one row per page: when, the host, and the reason it was thin. The
//! counts say whether littleguy needs a browser. A row holds no path, no
//! query and no page text.

use autumn_harvest_agent::AgentError;
use rusqlite::params;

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
        self.read(|conn| {
            let (total, thin): (i64, i64) = conn.query_row(
                "SELECT count(*), count(thin) FROM fetch_log WHERE at_ms >= ?1",
                params![since_ms],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            let grouped = |column: &str, limit: u32| -> rusqlite::Result<Vec<(String, u64)>> {
                let mut statement = conn.prepare(&format!(
                    "SELECT {column}, count(*) AS n FROM fetch_log \
                     WHERE at_ms >= ?1 AND thin IS NOT NULL \
                     GROUP BY {column} ORDER BY n DESC, {column} LIMIT ?2"
                ))?;
                let rows = statement.query_map(params![since_ms, limit], |row| {
                    Ok((row.get(0)?, count(row.get(1)?)))
                })?;
                rows.collect()
            };
            Ok(FetchStats {
                total: count(total),
                thin: count(thin),
                reasons: grouped("thin", u32::MAX)?,
                hosts: grouped("host", top)?,
            })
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

impl SqliteStores {
    /// The pages of each host read at or after `since_ms`, by host name
    /// (ADR `the-owner-sees-what-the-assistant-reads`). The log holds at
    /// most [`MAX_FETCHES`] rows, so the list stays short.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn fetch_hosts(&self, since_ms: i64) -> Result<Vec<HostCount>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(
                "SELECT host, count(*), count(thin), max(at_ms) FROM fetch_log \
                 WHERE at_ms >= ?1 GROUP BY host ORDER BY host",
            )?;
            let rows = statement.query_map(params![since_ms], |row| {
                Ok(HostCount {
                    host: row.get(0)?,
                    pages: count(row.get(1)?),
                    thin: count(row.get(2)?),
                    last_ms: row.get(3)?,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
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

/// A SQLite count, which is never negative.
fn count(n: i64) -> u64 {
    u64::try_from(n).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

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
