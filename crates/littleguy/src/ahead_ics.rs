//! The Ahead list as a calendar (ADR `the-owner-adds-ahead-to-a-calendar`).
//!
//! `lg ahead --ics` and `/ahead.ics` turn the look-ahead list into an
//! iCalendar file (RFC 5545). Each entry becomes one event at its time,
//! so the owner sees the booked wakes, the goal checks, the brief, the
//! memory pass and the heartbeat beside the meetings of the day.
//!
//! - **One moment each.** An event has a start and no end, so it lasts
//!   no time. It is transparent, so it never marks the owner busy.
//! - **Stable ids.** A booked wake and a goal keep their number as the
//!   `UID` of their event. A brief slot, a memory pass and a heartbeat
//!   take their time. So a calendar that imports the file again updates
//!   each event in place.
//! - **No private notes.** The file holds what the Ahead page shows and
//!   nothing more: the text of a wake, the title of a goal, the forecast.
//!   A hidden character of a text shows as a `<U+XXXX>` mark, as on the
//!   page.
//!
//! The kernel [`littleguy_core::ics`] escapes each text and folds each line.

use jiff::Timestamp;
use littleguy_core::ahead::{Entry, Reason};
use littleguy_core::code_text;
use littleguy_core::ics::{CRLF, fold, text};

/// The name of the file that the owner saves.
pub const FILE_NAME: &str = "littleguy-ahead.ics";

/// The media type of the file.
pub const MEDIA_TYPE: &str = "text/calendar; charset=utf-8";

/// The product id of the file (RFC 5545, 3.7.3).
const PRODUCT: &str = "-//autumn-foundation//littleguy ahead//EN";

/// The calendar of `entries`, as the list of `now_ms` gave them.
#[must_use]
pub fn calendar(now_ms: i64, entries: &[Entry]) -> String {
    let stamp = utc(now_ms);
    let mut lines = vec![
        String::from("BEGIN:VCALENDAR"),
        String::from("VERSION:2.0"),
        format!("PRODID:{PRODUCT}"),
        String::from("CALSCALE:GREGORIAN"),
        String::from("METHOD:PUBLISH"),
        String::from("X-WR-CALNAME:littleguy ahead"),
    ];
    for entry in entries {
        lines.extend([
            String::from("BEGIN:VEVENT"),
            format!("UID:{}@littleguy", uid(entry)),
            format!("DTSTAMP:{stamp}"),
            format!("DTSTART:{}", utc(entry.at_ms)),
            format!("SUMMARY:{}", text(&summary(entry))),
            format!("DESCRIPTION:{}", text(&description(entry))),
            format!("CATEGORIES:{}", entry.reason.as_str()),
            String::from("TRANSP:TRANSPARENT"),
            String::from("END:VEVENT"),
        ]);
    }
    lines.push(String::from("END:VCALENDAR"));
    let mut out = String::new();
    for line in lines {
        out.push_str(&fold(&line));
        out.push_str(CRLF);
    }
    out
}

/// The id of the event of `entry`, before the `@littleguy` domain.
fn uid(entry: &Entry) -> String {
    match (entry.reason, entry.id) {
        // A booked wake and a goal keep their number, so a goal that
        // comes due again moves its one event.
        (Reason::Booked | Reason::Goal, Some(id)) => format!("{}-{id}", entry.reason.as_str()),
        (reason, _) => format!("{}-{}", reason.as_str(), entry.at_ms),
    }
}

/// The title of the event: the reason, then what it is about. The model
/// writes the text of a wake, so a hidden character shows as a mark.
fn summary(entry: &Entry) -> String {
    if entry.about.is_empty() {
        format!("littleguy: {}", entry.reason.label())
    } else {
        format!(
            "littleguy: {}: {}",
            entry.reason.label(),
            code_text::text(&entry.about)
        )
    }
}

/// The note of the event: the reason with its number, and the forecast.
fn description(entry: &Entry) -> String {
    let mut note = String::from(entry.reason.label());
    if let Some(id) = entry.id {
        note.push(' ');
        note.push_str(&id.to_string());
    }
    if let Some(forecast) = entry.forecast() {
        note.push_str(": ");
        note.push_str(forecast);
    }
    note.push_str(". From the Ahead list of littleguy, a forecast.");
    note
}

/// `at_ms` as a UTC date and time of the format, such as
/// `20261109T060000Z`. A time out of range of the clock is the epoch.
fn utc(at_ms: i64) -> String {
    Timestamp::from_millisecond(at_ms)
        .unwrap_or(Timestamp::UNIX_EPOCH)
        .strftime("%Y%m%dT%H%M%SZ")
        .to_string()
}

#[cfg(test)]
mod tests {
    use littleguy_core::ics::LINE_OCTETS;

    use super::*;

    /// 2026-11-09T06:00:00Z.
    const NOW: i64 = 1_794_204_000_000;
    const HOUR: i64 = 3_600_000;

    fn entry(reason: Reason, at_ms: i64, id: Option<i64>, about: &str) -> Entry {
        Entry {
            at_ms,
            reason,
            id,
            about: String::from(about),
            spends: None,
        }
    }

    /// The value of each line of `calendar` with the property `name`.
    fn values<'a>(calendar: &'a str, name: &str) -> Vec<&'a str> {
        let head = format!("{name}:");
        calendar
            .split(CRLF)
            .filter_map(|line| line.strip_prefix(head.as_str()))
            .collect()
    }

    #[test]
    fn an_empty_list_is_a_calendar_with_no_event() {
        let calendar = calendar(NOW, &[]);
        assert!(calendar.starts_with("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n"));
        assert!(calendar.ends_with("END:VCALENDAR\r\n"));
        assert_eq!(values(&calendar, "BEGIN"), ["VCALENDAR"]);
    }

    #[test]
    fn each_entry_is_one_event_at_its_time() {
        let mut beat = entry(Reason::Heartbeat, NOW + HOUR, None, "");
        beat.spends = Some(false);
        let entries = [
            beat,
            entry(Reason::Goal, NOW + 2 * HOUR, Some(4), "Fix links"),
            entry(
                Reason::Booked,
                NOW + 3 * HOUR,
                Some(12),
                "the deploy, again",
            ),
        ];
        let calendar = calendar(NOW, &entries);
        assert_eq!(values(&calendar, "BEGIN").len(), 4);
        assert_eq!(
            values(&calendar, "DTSTART"),
            ["20261109T070000Z", "20261109T080000Z", "20261109T090000Z"]
        );
        assert_eq!(values(&calendar, "DTSTAMP"), ["20261109T060000Z"; 3]);
        assert_eq!(
            values(&calendar, "UID"),
            [
                format!("heartbeat-{}@littleguy", NOW + HOUR),
                String::from("goal-4@littleguy"),
                String::from("booked-12@littleguy"),
            ]
        );
        assert_eq!(
            values(&calendar, "SUMMARY"),
            [
                "littleguy: heartbeat",
                "littleguy: goal due: Fix links",
                "littleguy: booked wake: the deploy\\, again",
            ]
        );
        let notes = values(&calendar, "DESCRIPTION");
        assert!(notes[0].starts_with("heartbeat: skips\\, with no model call."));
        assert!(notes[1].starts_with("goal due 4: checked at the next heartbeat."));
        assert_eq!(values(&calendar, "TRANSP"), ["TRANSPARENT"; 3]);
    }

    #[test]
    fn a_long_wake_folds_and_breaks_no_line() {
        let about = "line one\nline two; ".repeat(10);
        let calendar = calendar(NOW, &[entry(Reason::Booked, NOW, Some(1), &about)]);
        for line in calendar.split(CRLF) {
            assert!(line.len() <= LINE_OCTETS, "{line}");
            assert!(!line.contains('\n') && !line.contains('\r'));
        }
        // Unfolding gives back the escaped text whole.
        let unfolded = calendar.replace("\r\n ", "");
        assert!(unfolded.contains(&text(&about)));
    }

    /// Issue 237: a bidi override in the text of a wake shows as a mark in
    /// the calendar too, so it cannot reverse the title of the event.
    #[test]
    fn a_hidden_character_of_a_wake_shows_as_a_mark() {
        let about = "check \u{202e}ih";
        let calendar = calendar(NOW, &[entry(Reason::Booked, NOW, Some(1), about)]);
        assert_eq!(
            values(&calendar, "SUMMARY"),
            ["littleguy: booked wake: check <U+202E>ih"]
        );
        assert!(!calendar.contains('\u{202e}'), "{calendar}");
    }

    /// The nightly memory pass is an event of its own.
    #[test]
    fn the_memory_pass_is_an_event_at_its_time() {
        let calendar = calendar(NOW, &[entry(Reason::Memory, NOW, None, "")]);
        assert_eq!(values(&calendar, "CATEGORIES"), ["memory"]);
        assert_eq!(values(&calendar, "SUMMARY"), ["littleguy: memory pass"]);
        assert_eq!(
            values(&calendar, "UID"),
            [format!("memory-{NOW}@littleguy")]
        );
    }

    #[test]
    fn a_time_out_of_range_is_the_epoch() {
        assert_eq!(utc(i64::MAX), "19700101T000000Z");
    }
}
