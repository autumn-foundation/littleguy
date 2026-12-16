# ADR: The owner adds Ahead to a calendar

## Status

Proposed, 2026-12-12, by the Nova persona run. It waits for Mark.
Amended 2026-12-16 (issue 237): the memory pass is an event too, and a
hidden character of a title shows as a `<U+XXXX>` mark.

## Context

The Ahead list (ADR `the-owner-looks-ahead`) says what wakes the assistant
next: the booked wakes, the goal checks, the brief slots and the armed
heartbeat. The owner reads it on a page or in a terminal. An owner plans a
day in a calendar, though, and the calendar knows nothing of littleguy. So
"the assistant looks at the deploy again at three, right after my review"
needs two windows side by side.

Every calendar app imports an iCalendar file (RFC 5545). The format is
plain text, so it needs no new crate.

## Decision

- **One file.** `calendar(now_ms, entries)` in
  `crates/littleguy/src/ahead_ics.rs` renders the entries of
  `Response::Ahead` as one `VCALENDAR`. It reads the same answer that the
  page shows, so the two never differ.
- **One moment each.** An event has a `DTSTART` in UTC and no end, so it
  lasts no time (RFC 5545, 3.6.1). It is `TRANSP:TRANSPARENT`, so it never
  marks the owner busy. `CATEGORIES` holds the reason.
- **Stable ids.** A booked wake is `booked-<id>@littleguy` and a goal is
  `goal-<id>@littleguy`. A brief slot, a memory pass and a heartbeat
  use their time in the `UID`. A calendar that imports the file again updates each
  event in place, and a goal that comes due again moves its one event.
- **Two doors.** `lg ahead --ics [--hours N]` prints the file, and a
  refusal of the daemon goes to the error stream. `GET /ahead.ics?hours=N`
  serves it as an attachment, behind the session of the owner, on the
  loopback bind of the pages (ADR 0015). The Ahead page links to it.
- **The format, proved.** `littleguy-core::ics` escapes each text value
  (3.3.11) and folds each line to 75 octets (3.1). Verus proves `cut`:
  each part holds one octet at least and no more than the limit, stays in
  the line, and ends where no UTF-8 sequence goes on.
- **A feature.** `ahead-ics` needs `ahead`, and is on by default
  (ADR 0026). A build without it has no flag, no route and no link.

## Consequences

- The file holds what the Ahead page holds and nothing more: the text of
  a wake, the title of a goal, the forecast of a heartbeat. The owner
  decides where it goes.
- The file is a snapshot. A wake booked later shows only in a later file.
- A calendar app cannot subscribe, as `/ahead.ics` takes the session of
  the owner. A feed that an app polls needs its own token, and a token on
  a route is a choice for Mark (ADR 0015). It is a follow-up, not this
  change.
- Later: a `VALARM` for a booked wake; the times of the Ahead list in the
  clock zone of the owner.
