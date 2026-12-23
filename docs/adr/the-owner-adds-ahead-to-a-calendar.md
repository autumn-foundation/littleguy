# ADR: The owner adds Ahead to a calendar

## Status

Proposed, 2026-12-12, by the Nova persona run. It waits for Mark.
Amended 2026-12-16 (issue 237): the memory pass is an event too, and a
hidden character of a title shows as a `<U+XXXX>` mark.
Amended 2026-12-23 (issue 353): a heartbeat, a brief slot and a memory pass
move their event, a cancelled wake leaves the calendar, and two daemons
never share an event.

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
- **Stable ids.** A booked wake is `booked-<id>` and a goal is
  `goal-<id>`. The one armed heartbeat is `heartbeat`. A brief slot is
  `brief-<local day>`, such as `brief-20261109`, and a memory pass is
  `memory-<local day>`. A later slot of one day adds its place in the day,
  as in `brief-20261109-2`. A slot that ran still counts, so the names do
  not shift during the day. A calendar that imports the file again moves
  each event in place.
- **One domain for each daemon.** The `UID` ends in
  `@<calendar id>.littleguy`. The id is 128 random bits in the store of the
  wakes, made at the first Ahead list. It moves with the wakes, and a new
  store gets a new id, as its wakes count from 1 again. RFC 5545, 3.8.4.7
  asks for a globally unique `UID`. A daemon with no store has the plain
  domain `littleguy`.
- **The later file wins.** `SEQUENCE` is the minute of the list since the
  epoch. RFC 5546, 2.1.4 asks for a higher number when a time or a status
  changes.
- **A cancelled wake goes.** The file also holds each cancelled wake whose
  time is still ahead in the window, as an event with `STATUS:CANCELLED`.
  At most 50 of them. With goals and ideas off, no booked wake runs, so the
  file marks the pending ones in the same way. The page and the terminal list do not show them.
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

- The file holds what the Ahead page holds, and the cancelled wakes: the
  text of a wake, the title of a goal, the forecast of a heartbeat. The owner
  decides where it goes.
- The file is a snapshot. A wake booked later shows only in a later file.
- A wake that fired keeps its event. It is in the past, at its time.
- An event with no successor stays: a brief day that a new schedule drops,
  a goal that ended or paused, a heartbeat that the owner turned off. The
  file cannot tell which events an earlier file held.
- An event from a file before issue 353 has an old `UID`. The first import
  after the upgrade adds each event once more. The owner deletes the old
  ones.
- A calendar app cannot subscribe, as `/ahead.ics` takes the session of
  the owner. A feed that an app polls needs its own token, and a token on
  a route is a choice for Mark (ADR 0015). It is a follow-up, not this
  change.
- Later: a `VALARM` for a booked wake; the times of the Ahead list in the
  clock zone of the owner.
