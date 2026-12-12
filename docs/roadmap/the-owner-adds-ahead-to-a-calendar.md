---
status: done
---

The owner adds Ahead to a calendar: `lg ahead --ics` and the "Add to a
calendar" link of the Ahead page turn the look-ahead list into an
iCalendar file, one event for each booked wake, goal check, brief slot and
armed heartbeat, so a calendar shows them beside the day of the owner. The
`ahead-ics` cargo feature, a Verus-proved line fold in `littleguy-core::ics`
([ADR: the owner adds Ahead to a calendar](../adr/the-owner-adds-ahead-to-a-calendar.md))
