//! The current time for the assistant (ADR 0065).
//!
//! A model knows no clock. So the daemon puts a clock line at the head of
//! each message that it sends to the assistant, and after the mark line of
//! each wake. The line gives the local time of the owner, in the time zone
//! of `[memory] timezone`. The `now` tool gives a fresh reading inside a
//! long run.
//!
//! The line goes into the message, not into the system prompt. The system
//! prompt is the head of the prompt cache, so a line there that changes on
//! each turn makes each call pay for the whole conversation again. A line
//! in a message is written once, and the transcript keeps it. So each
//! earlier message also says when it came.
//!
//! The pages and the answer lookup read a message without its clock line
//! ([`unstamped`]). That part compiles in every build, because a
//! transcript can hold a line from a build with the clock.

#[cfg(feature = "clock")]
use autumn_harvest_agent::{FnTool, Tool, ToolEffect};
#[cfg(feature = "clock")]
use jiff::{Timestamp, tz::TimeZone};

#[cfg(feature = "clock")]
use littleguy_core::clock::CLOCK_MARK;
pub use littleguy_core::clock::unstamped;

/// The time zone of `name`, or UTC when no zone has that name. The config
/// checks the name at load, so UTC only covers a zone that a later tzdb
/// drops.
#[cfg(feature = "clock")]
#[must_use]
pub fn zone(name: &str) -> TimeZone {
    TimeZone::get(name).unwrap_or_else(|error| {
        tracing::warn!(%error, zone = name, "the clock uses UTC");
        TimeZone::UTC
    })
}

/// `at` in `zone`, as a person reads it: the weekday, the date, the time to
/// the minute, the zone abbreviation, the offset and the zone name.
#[cfg(feature = "clock")]
#[must_use]
pub fn reading(at: Timestamp, zone: &TimeZone) -> String {
    let zoned = at.to_zoned_datetime(zone.clone());
    let name = zone.iana_name().unwrap_or("UTC");
    format!(
        "{} ({name})",
        zoned.strftime("%A %Y-%m-%d %H:%M %Z, UTC%:z")
    )
}

/// The clock line of `at` in `zone`.
#[cfg(feature = "clock")]
#[must_use]
pub fn line(at: Timestamp, zone: &TimeZone) -> String {
    format!("{CLOCK_MARK} {}", reading(at, zone))
}

/// `text` with the clock line of `at` at its head.
#[cfg(feature = "clock")]
#[must_use]
pub fn stamped(text: &str, at: Timestamp, zone: &TimeZone) -> String {
    format!("{}\n{text}", line(at, zone))
}

/// A tick prompt with the clock line of `at` after its mark line. A tick
/// prompt starts with its mark, so `wake::is_tick` still knows it.
#[cfg(feature = "clock")]
#[must_use]
pub fn stamped_tick(prompt: &str, at: Timestamp, zone: &TimeZone) -> String {
    let line = line(at, zone);
    prompt.split_once('\n').map_or_else(
        || format!("{prompt}\n{line}"),
        |(mark, rest)| format!("{mark}\n{line}\n{rest}"),
    )
}

/// The `now` tool: the current time in `zone`, and the instant in UTC. A
/// tool result is recorded, so a replay reads the same time.
#[cfg(feature = "clock")]
#[must_use]
pub fn tool(zone: TimeZone) -> std::sync::Arc<dyn Tool> {
    FnTool::new(
        "now",
        "Read the current date and time. Each message already starts with the time it \
         came. Call this tool when you need the time again, for example in a long task.",
        serde_json::json!({"type": "object", "properties": {}}),
        move |_input| {
            let zone = zone.clone();
            async move {
                let at = Timestamp::now();
                Ok(serde_json::json!({
                    "local": reading(at, &zone),
                    "utc": crate::stamp::rfc3339(at),
                }))
            }
        },
    )
    .effect(ToolEffect::ReadOnly)
    .shared()
}

#[cfg(test)]
#[cfg(feature = "clock")]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    #[test]
    fn the_reading_is_local_with_its_offset_and_zone() {
        let new_york = zone("America/New_York");
        assert_eq!(
            reading(at("2026-12-06T02:42:00Z"), &new_york),
            "Saturday 2026-12-05 21:42 EST, UTC-05:00 (America/New_York)"
        );
        assert_eq!(
            reading(at("2026-07-04T16:05:59Z"), &zone("UTC")),
            "Saturday 2026-07-04 16:05 UTC, UTC+00:00 (UTC)"
        );
    }

    #[test]
    fn summer_time_changes_the_abbreviation_and_the_offset() {
        assert_eq!(
            reading(at("2026-07-01T12:00:00Z"), &zone("Europe/London")),
            "Wednesday 2026-07-01 13:00 BST, UTC+01:00 (Europe/London)"
        );
    }

    #[test]
    fn an_unknown_zone_reads_as_utc() {
        assert_eq!(zone("Mars/Olympus"), TimeZone::UTC);
    }

    #[test]
    fn a_stamped_message_starts_with_the_clock_line() {
        let text = stamped("what day is it?", at("2026-12-06T02:42:00Z"), &zone("UTC"));
        assert_eq!(
            text,
            "[littleguy clock] Sunday 2026-12-06 02:42 UTC, UTC+00:00 (UTC)\nwhat day is it?"
        );
        assert_eq!(unstamped(&text), "what day is it?");
    }

    #[test]
    fn a_stamped_tick_keeps_its_mark_first() {
        let prompt = "[littleguy heartbeat]\nLook at the goals.";
        let text = stamped_tick(prompt, at("2026-12-06T02:42:00Z"), &zone("UTC"));
        assert!(crate::wake::is_tick(&text));
        assert_eq!(
            text,
            "[littleguy heartbeat]\n[littleguy clock] Sunday 2026-12-06 02:42 UTC, \
                 UTC+00:00 (UTC)\nLook at the goals."
        );
        assert_eq!(
            stamped_tick(
                "[littleguy brief]",
                at("2026-12-06T02:42:00Z"),
                &zone("UTC")
            ),
            "[littleguy brief]\n[littleguy clock] Sunday 2026-12-06 02:42 UTC, UTC+00:00 (UTC)"
        );
    }

    #[tokio::test]
    async fn the_now_tool_reads_the_clock_and_only_reads() {
        let tool = tool(zone("UTC"));
        assert_eq!(tool.name(), "now");
        assert_eq!(tool.effect(), ToolEffect::ReadOnly);
        let before = Timestamp::now();
        let ctx = autumn_harvest_agent::ToolContext {
            run_id: autumn_harvest_agent::RunId::new("r"),
            call_id: String::from("c"),
            session_id: None,
            step: 0,
            workspace: None,
        };
        let out = tool.execute(serde_json::json!({}), &ctx).await.unwrap();
        let utc: Timestamp = out["utc"].as_str().unwrap().parse().unwrap();
        assert!(utc >= before - jiff::SignedDuration::from_secs(1));
        assert!(out["local"].as_str().unwrap().ends_with("(UTC)"));
    }

    proptest! {
        /// A stamp comes off whole, whatever the text and the time.
        #[test]
        fn a_stamp_comes_off_whole(
            text in any::<String>(),
            secs in 0_i64..4_102_444_800,
            name in prop::sample::select(vec![
                "UTC", "America/New_York", "Asia/Kolkata", "Pacific/Chatham",
            ]),
        ) {
            let at = Timestamp::from_second(secs).unwrap();
            let stamped = stamped(&text, at, &zone(name));
            prop_assert_eq!(unstamped(&stamped), text.as_str());
        }
    }
}
