//! The sources of the owner (ADR `the-owner-sees-what-the-assistant-reads`).
//!
//! The fetch log keeps one row for each page that `web_fetch` read: the
//! time, the host and why the page came back thin (ADR 0063). This read
//! counts the pages of a window host by host, and says whether the thin
//! ones call for a browser. It changes nothing.
//!
//! The fetch log keeps the newest rows only. When it is full and its
//! oldest row is in the window, older pages of the window are gone, and
//! the answer says so.

use anyhow::Result;
use littleguy_core::Config;
use littleguy_core::sources::{HostReads, days_of, since_ms, tally};
use littleguy_stores::SqliteStores;
use littleguy_stores::fetch_log::MAX_FETCHES;

use crate::protocol::Response;

/// Why no page reaches the fetch log under `config`, with or without
/// `stores`. `None` when the log is on.
fn off_for(config: &Config, has_stores: bool) -> Option<String> {
    if !config.tools.web_fetch {
        Some(String::from(
            "the assistant reads no web page: `[tools] web_fetch` is off",
        ))
    } else if !config.tools.runs {
        Some(String::from(
            "the fetch log is off: `[tools] runs` is off, so no page is logged",
        ))
    } else if !config.memory.enabled || !has_stores {
        Some(String::from(
            "the fetch log is off: it lives in the memory store, and the memory is off",
        ))
    } else {
        None
    }
}

/// The pages of the last `days` days up to `now_ms`, host by host, from
/// the fetch log of `stores`.
///
/// # Errors
///
/// Returns an error when the store fails.
pub(super) fn answer(
    config: &Config,
    stores: Option<&SqliteStores>,
    days: Option<u32>,
    now_ms: i64,
) -> Result<Response> {
    let Some(stores) = stores.filter(|_| off_for(config, true).is_none()) else {
        let message = off_for(config, stores.is_some()).unwrap_or_default();
        return Ok(Response::Off { message });
    };
    let days = days_of(days);
    let since = since_ms(now_ms, days);
    let hosts: Vec<HostReads> = stores
        .fetch_hosts(since)?
        .into_iter()
        .map(|row| HostReads {
            host: row.host,
            pages: row.pages,
            thin: row.thin,
            last_ms: row.last_ms,
        })
        .collect();
    let reasons = stores.fetch_stats(since, 0)?.reasons;
    let reach = stores.fetch_log_reach()?;
    let full = i64::try_from(reach.rows).is_ok_and(|rows| rows >= MAX_FETCHES);
    Ok(Response::Sources {
        now_ms,
        days,
        partial: full && reach.oldest_ms.is_some_and(|oldest| oldest > since),
        sources: tally(&hosts, reasons),
    })
}

#[cfg(test)]
mod tests {
    use littleguy_core::sources::{DAY_MS, Verdict};
    use littleguy_stores::fetch_log::Fetch;

    use super::*;

    /// 2026-12-16T12:00:00Z.
    const NOW: i64 = 1_797_422_400_000;

    fn config() -> Config {
        Config::for_owner(littleguy_core::OwnerName::new("mark").unwrap())
    }

    fn fetch(stores: &SqliteStores, days_ago: i64, host: &str, thin: Option<&str>) {
        stores
            .record_fetch(&Fetch {
                at_ms: NOW - days_ago * DAY_MS,
                host: host.to_owned(),
                thin: thin.map(str::to_owned),
            })
            .unwrap();
    }

    #[test]
    fn the_answer_counts_the_hosts_of_the_window() {
        let stores = SqliteStores::open_in_memory().unwrap();
        fetch(&stores, 30, "old.example", Some("empty_root"));
        for _ in 0..18 {
            fetch(&stores, 2, "arxiv.org", None);
        }
        fetch(&stores, 1, "notion.site", Some("empty_root"));
        fetch(&stores, 1, "notion.site", Some("js_notice"));
        let Response::Sources {
            now_ms,
            days,
            partial,
            sources,
        } = answer(&config(), Some(&stores), None, NOW).unwrap()
        else {
            panic!("not the sources");
        };
        assert_eq!((now_ms, days, partial), (NOW, 14, false));
        assert_eq!((sources.pages, sources.thin), (20, 2));
        assert_eq!(sources.verdict, Verdict::Browser);
        assert_eq!(sources.hosts[0].host, "arxiv.org");
        assert!(sources.hosts[1].mostly_thin);
        assert_eq!(sources.reasons.len(), 2);
        assert!(
            sources.hosts.iter().all(|host| host.host != "old.example"),
            "a page older than the window stays out"
        );
    }

    #[test]
    fn a_full_log_that_starts_in_the_window_is_partial() {
        let stores = SqliteStores::open_in_memory().unwrap();
        for _ in 0..=MAX_FETCHES {
            fetch(&stores, 1, "a.example", None);
        }
        let Ok(Response::Sources { partial, .. }) = answer(&config(), Some(&stores), Some(7), NOW)
        else {
            panic!("not the sources");
        };
        assert!(partial);
    }

    #[test]
    fn each_switch_that_stops_the_log_says_so() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let off = |config: &Config, stores: Option<&SqliteStores>| match answer(
            config, stores, None, NOW,
        )
        .unwrap()
        {
            Response::Off { message } => message,
            other => panic!("not off: {other:?}"),
        };
        let mut no_fetch = config();
        no_fetch.tools.web_fetch = false;
        assert!(off(&no_fetch, Some(&stores)).contains("web_fetch"));
        let mut no_runs = config();
        no_runs.tools.runs = false;
        assert!(off(&no_runs, Some(&stores)).contains("[tools] runs"));
        assert!(off(&config(), None).contains("memory is off"));
    }
}
