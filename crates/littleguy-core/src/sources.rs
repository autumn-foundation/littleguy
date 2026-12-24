//! The sources kernel (ADR `the-owner-sees-what-the-assistant-reads`):
//! which hosts the assistant read on the web, and whether the pages that
//! came back thin call for a browser.
//!
//! `web_fetch` runs no JavaScript. The fetch log keeps one row per page
//! that it read: the time, the host and why the page came back thin, if it
//! did (ADR 0063). ADR 0063 names a browser as its second step, once more
//! than about 5% of the pages of two weeks are thin. Only the assistant
//! read those counts, through `web_fetch_stats`. This kernel gives them to
//! the owner, host by host, with a verdict:
//!
//! - [`Verdict::TooFew`]: fewer than [`MIN_PAGES`] pages, too few to judge.
//! - [`Verdict::Enough`]: one page in [`THIN_PART`] or fewer came back
//!   thin, so `web_fetch` reads what the assistant needs.
//! - [`Verdict::Browser`]: more than one page in [`THIN_PART`] came back
//!   thin, so step 2 of ADR 0063 is due.
//!
//! `formal/verus/src/sources.rs` proves [`verdict`] and [`mostly_thin`].
//! Their bodies between the mirror markers match the proof. `verus_mirror`
//! fails when they drift.

use serde::{Deserialize, Serialize};

/// The milliseconds of one day.
pub const DAY_MS: i64 = 86_400_000;

/// The default window, in days: the two weeks of ADR 0063.
pub const DEFAULT_DAYS: u32 = 14;

/// The widest window, in days.
pub const MAX_DAYS: u32 = 90;

/// The most hosts that an answer lists. The rest only count.
pub const TOP_HOSTS: usize = 40;

/// The fewest pages of a window that give a verdict.
pub const MIN_PAGES: u64 = 20;

/// One page in this many is the share of thin pages that ADR 0063 names
/// for a browser: 5%.
pub const THIN_PART: u64 = 20;

/// What the thin pages of a window call for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Fewer than [`MIN_PAGES`] pages: too few to judge.
    TooFew,
    /// One page in [`THIN_PART`] or fewer came back thin.
    Enough,
    /// More than one page in [`THIN_PART`] came back thin.
    Browser,
}

impl Verdict {
    /// The word of the verdict, as the page and the CLI show it.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::TooFew => "too few pages",
            Self::Enough => "web_fetch is enough",
            Self::Browser => "a browser would help",
        }
    }
}

/// The verdict of a window of `pages` pages, `thin` of them thin.
///
/// `thin > pages / THIN_PART` is `thin * THIN_PART > pages` for whole
/// numbers, with no product that can overflow.
#[must_use]
pub const fn verdict(pages: u64, thin: u64) -> Verdict {
    // mirror-begin verdict
    if pages < MIN_PAGES {
        Verdict::TooFew
    } else if thin > pages / THIN_PART {
        Verdict::Browser
    } else {
        Verdict::Enough
    }
    // mirror-end verdict
}

/// Whether more than half of the `pages` pages of a host came back thin.
#[must_use]
pub const fn mostly_thin(pages: u64, thin: u64) -> bool {
    // mirror-begin mostly_thin
    thin > pages / 2
    // mirror-end mostly_thin
}

/// The days of a window: [`DEFAULT_DAYS`] when unset, and between one and
/// [`MAX_DAYS`].
#[must_use]
pub fn days_of(days: Option<u32>) -> u32 {
    days.unwrap_or(DEFAULT_DAYS).clamp(1, MAX_DAYS)
}

/// The start of a window of `days` days up to `now_ms`.
#[must_use]
pub fn since_ms(now_ms: i64, days: u32) -> i64 {
    now_ms.saturating_sub(i64::from(days).saturating_mul(DAY_MS))
}

/// The whole percent that `part` is of `whole`, rounded down. Zero of an
/// empty whole.
#[must_use]
pub fn percent(part: u64, whole: u64) -> u64 {
    if whole == 0 {
        return 0;
    }
    let share = u128::from(part) * 100 / u128::from(whole);
    u64::try_from(share).unwrap_or(u64::MAX)
}

/// The tenths of a percent that `part` is of `whole`, rounded to the
/// nearest. Zero of an empty whole.
fn tenths(part: u64, whole: u64) -> u64 {
    if whole == 0 {
        return 0;
    }
    let whole = u128::from(whole);
    let share = (u128::from(part) * 1000 + whole / 2) / whole;
    u64::try_from(share).unwrap_or(u64::MAX)
}

/// The share of thin pages next to the verdict, with one decimal as
/// `run_log` gives it.
///
/// The reader compares this number with 5%, so it must agree with
/// [`verdict`]. A share a little over 5% can still round to 5.0%. Then
/// words say on which side it is.
fn share_word(thin: u64, pages: u64) -> String {
    let share = tenths(thin, pages);
    if verdict(pages, thin) == Verdict::Browser && share <= 1000 / THIN_PART {
        return String::from("just over 5%");
    }
    format!("{}.{}%", share / 10, share % 10)
}

/// The pages of one host in the window, as the fetch log counts them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostReads {
    /// The host of the final URL.
    pub host: String,
    /// The pages read.
    pub pages: u64,
    /// The pages that came back thin.
    pub thin: u64,
    /// The newest page, in epoch milliseconds.
    pub last_ms: i64,
}

/// One host of the answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Host {
    /// The host of the final URL. It is outside text: show it escaped.
    pub host: String,
    /// The pages read.
    pub pages: u64,
    /// The pages that came back thin.
    pub thin: u64,
    /// The newest page, in epoch milliseconds.
    pub last_ms: i64,
    /// Whether more than half of its pages came back thin.
    pub mostly_thin: bool,
}

/// The pages of a window, host by host, with the verdict.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sources {
    /// Every page read.
    pub pages: u64,
    /// The pages that came back thin.
    pub thin: u64,
    /// What the thin pages call for.
    pub verdict: Verdict,
    /// The hosts with the most pages first, at most [`TOP_HOSTS`].
    pub hosts: Vec<Host>,
    /// The hosts past [`TOP_HOSTS`], which only count.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub more_hosts: u64,
    /// The thin pages per reason, most first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<(String, u64)>,
}

impl Default for Sources {
    fn default() -> Self {
        tally(&[], Vec::new())
    }
}

/// Whether `n` is zero, for serde.
#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde passes the field by reference"
)]
const fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// The answer of the `hosts` of a window and the thin `reasons`. The
/// hosts with the most pages come first, then the ones with the most thin
/// pages, then by name.
#[must_use]
pub fn tally(hosts: &[HostReads], reasons: Vec<(String, u64)>) -> Sources {
    let pages = hosts
        .iter()
        .fold(0_u64, |sum, host| sum.saturating_add(host.pages));
    let thin = hosts
        .iter()
        .fold(0_u64, |sum, host| sum.saturating_add(host.thin));
    let mut rows: Vec<Host> = hosts
        .iter()
        .map(|host| Host {
            host: host.host.clone(),
            pages: host.pages,
            thin: host.thin,
            last_ms: host.last_ms,
            mostly_thin: mostly_thin(host.pages, host.thin),
        })
        .collect();
    rows.sort_by(|a, b| {
        b.pages
            .cmp(&a.pages)
            .then_with(|| b.thin.cmp(&a.thin))
            .then_with(|| a.host.cmp(&b.host))
    });
    let more_hosts = u64::try_from(rows.len().saturating_sub(TOP_HOSTS)).unwrap_or(u64::MAX);
    rows.truncate(TOP_HOSTS);
    Sources {
        pages,
        thin,
        verdict: verdict(pages, thin),
        hosts: rows,
        more_hosts,
        reasons,
    }
}

/// What the verdict of `sources` means for the owner, in one or two
/// sentences.
#[must_use]
pub fn advice(sources: &Sources) -> String {
    let share = share_word(sources.thin, sources.pages);
    match sources.verdict {
        Verdict::TooFew => format!(
            "{} read in this window: too few to judge. A verdict needs {MIN_PAGES} pages or more.",
            pages_word(sources.pages)
        ),
        Verdict::Enough => format!(
            "{} of {} came back thin ({share}), at or under the 5% of ADR 0063. \
             web_fetch reads what the assistant needs, so no browser is due.",
            sources.thin,
            pages_word(sources.pages)
        ),
        Verdict::Browser => {
            let worst: Vec<&str> = sources
                .hosts
                .iter()
                .filter(|host| host.mostly_thin)
                .take(3)
                .map(|host| host.host.as_str())
                .collect();
            let hosts = if worst.is_empty() {
                String::new()
            } else {
                format!(" The hosts that need it most: {}.", worst.join(", "))
            };
            format!(
                "{} of {} came back thin ({share}), over the 5% of ADR 0063. \
                 A browse tool would read them.{hosts}",
                sources.thin,
                pages_word(sources.pages)
            )
        }
    }
}

/// `n` pages, with the right noun.
fn pages_word(n: u64) -> String {
    if n == 1 {
        String::from("1 page")
    } else {
        format!("{n} pages")
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn host(name: &str, pages: u64, thin: u64) -> HostReads {
        HostReads {
            host: name.to_owned(),
            pages,
            thin,
            last_ms: 5,
        }
    }

    #[test]
    fn a_small_window_gives_no_verdict() {
        assert_eq!(verdict(0, 0), Verdict::TooFew);
        assert_eq!(verdict(19, 19), Verdict::TooFew);
    }

    #[test]
    fn one_page_in_twenty_is_still_enough() {
        assert_eq!(verdict(20, 0), Verdict::Enough);
        assert_eq!(verdict(20, 1), Verdict::Enough);
        assert_eq!(verdict(20, 2), Verdict::Browser);
        assert_eq!(verdict(39, 1), Verdict::Enough);
        assert_eq!(verdict(39, 2), Verdict::Browser);
        assert_eq!(verdict(40, 2), Verdict::Enough);
    }

    #[test]
    fn a_host_is_mostly_thin_past_half() {
        assert!(!mostly_thin(0, 0));
        assert!(!mostly_thin(4, 2));
        assert!(mostly_thin(4, 3));
        assert!(mostly_thin(1, 1));
        assert!(mostly_thin(3, 2));
    }

    #[test]
    fn the_window_defaults_to_two_weeks_and_stays_in_bounds() {
        assert_eq!(days_of(None), 14);
        assert_eq!(days_of(Some(0)), 1);
        assert_eq!(days_of(Some(365)), 90);
        assert_eq!(since_ms(10 * DAY_MS, 3), 7 * DAY_MS);
        assert_eq!(since_ms(i64::MIN, 90), i64::MIN);
    }

    #[test]
    fn a_percent_rounds_down_and_never_divides_by_zero() {
        assert_eq!(percent(0, 0), 0);
        assert_eq!(percent(1, 3), 33);
        assert_eq!(percent(u64::MAX, u64::MAX), 100);
    }

    #[test]
    fn the_tally_puts_the_busiest_host_first_and_counts_the_rest() {
        let mut hosts = vec![
            host("notion.site", 4, 4),
            host("arxiv.org", 30, 0),
            host("app.example", 4, 1),
        ];
        for n in 0..TOP_HOSTS {
            hosts.push(host(&format!("h{n:02}.example"), 1, 0));
        }
        let sources = tally(&hosts, vec![(String::from("empty_root"), 5)]);
        assert_eq!(sources.pages, 38 + 40);
        assert_eq!(sources.thin, 5);
        assert_eq!(sources.verdict, Verdict::Browser);
        assert_eq!(sources.hosts.len(), TOP_HOSTS);
        assert_eq!(sources.more_hosts, 3);
        let names: Vec<&str> = sources.hosts[..3]
            .iter()
            .map(|host| host.host.as_str())
            .collect();
        assert_eq!(names, ["arxiv.org", "notion.site", "app.example"]);
        assert!(sources.hosts[1].mostly_thin);
        assert!(!sources.hosts[2].mostly_thin);
    }

    #[test]
    fn the_advice_names_the_hosts_that_need_a_browser() {
        let sources = tally(
            &[host("arxiv.org", 30, 0), host("notion.site", 6, 5)],
            Vec::new(),
        );
        let text = advice(&sources);
        assert!(text.starts_with("5 of 36 pages came back thin (13.9%), over the 5%"));
        assert!(text.ends_with("The hosts that need it most: notion.site."));
    }

    #[test]
    fn the_advice_says_when_web_fetch_is_enough() {
        let sources = tally(&[host("arxiv.org", 40, 1)], Vec::new());
        assert_eq!(sources.verdict, Verdict::Enough);
        assert!(advice(&sources).contains("no browser is due"));
    }

    /// Issue #549: 2 of 39 and 3 of 60 both read "5%", with opposite
    /// verdicts.
    #[test]
    fn the_share_of_the_advice_agrees_with_its_verdict() {
        let text = |pages, thin| advice(&tally(&[host("a.example", pages, thin)], Vec::new()));
        assert!(text(39, 2).starts_with("2 of 39 pages came back thin (5.1%), over the 5%"));
        assert!(text(60, 3).starts_with("3 of 60 pages came back thin (5.0%), at or under the 5%"));
        // One decimal rounds 5.02% to 5.0% too.
        assert!(
            text(5000, 251)
                .starts_with("251 of 5000 pages came back thin (just over 5%), over the 5%")
        );
    }

    #[test]
    fn tenths_round_to_the_nearest_and_never_divide_by_zero() {
        assert_eq!(tenths(0, 0), 0);
        assert_eq!(tenths(1, 3), 333);
        assert_eq!(tenths(2, 3), 667);
        assert_eq!(tenths(u64::MAX, u64::MAX), 1000);
    }

    #[test]
    fn the_advice_of_an_empty_window_asks_for_more_pages() {
        let text = advice(&Sources::default());
        assert_eq!(
            text,
            "0 pages read in this window: too few to judge. A verdict needs 20 pages or more."
        );
        assert!(advice(&tally(&[host("a.example", 1, 0)], Vec::new())).starts_with("1 page read"));
    }

    #[test]
    fn the_answer_round_trips_and_leaves_out_empty_fields() {
        let sources = tally(&[host("arxiv.org", 2, 0)], Vec::new());
        let line = serde_json::to_string(&sources).unwrap();
        assert!(!line.contains("more_hosts"));
        assert!(!line.contains("reasons"));
        assert!(line.contains(r#""verdict":"too_few""#));
        assert_eq!(serde_json::from_str::<Sources>(&line).unwrap(), sources);
    }

    proptest! {
        #[test]
        fn the_verdict_matches_the_share(pages in 0_u64..10_000, thin in 0_u64..10_000) {
            let expected = if pages < MIN_PAGES {
                Verdict::TooFew
            } else if thin * THIN_PART > pages {
                Verdict::Browser
            } else {
                Verdict::Enough
            };
            prop_assert_eq!(verdict(pages, thin), expected);
            prop_assert_eq!(mostly_thin(pages, thin), thin * 2 > pages);
        }

        #[test]
        fn the_shown_share_never_contradicts_the_verdict(pages in MIN_PAGES..6_000, thin in 0_u64..600) {
            let thin = thin.min(pages);
            let shown = share_word(thin, pages);
            let number = shown.trim_end_matches('%').parse::<f64>();
            match verdict(pages, thin) {
                Verdict::Browser => prop_assert!(
                    shown == "just over 5%" || number.unwrap() > 5.0,
                    "{}", shown
                ),
                _ => prop_assert!(number.unwrap() <= 5.0, "{}", shown),
            }
        }

        #[test]
        fn the_tally_keeps_every_page(counts in proptest::collection::vec((1_u64..50, 0_u64..50), 0..60)) {
            let hosts: Vec<HostReads> = counts
                .iter()
                .enumerate()
                .map(|(n, (pages, thin))| host(&format!("h{n}"), *pages, (*thin).min(*pages)))
                .collect();
            let sources = tally(&hosts, Vec::new());
            let pages: u64 = hosts.iter().map(|host| host.pages).sum();
            prop_assert_eq!(sources.pages, pages);
            prop_assert!(sources.thin <= sources.pages);
            prop_assert_eq!(
                u64::try_from(sources.hosts.len()).unwrap() + sources.more_hosts,
                u64::try_from(hosts.len()).unwrap()
            );
            prop_assert!(sources.hosts.windows(2).all(|pair| pair[0].pages >= pair[1].pages));
        }
    }
}
