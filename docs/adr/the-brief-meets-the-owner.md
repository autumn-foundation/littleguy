# ADR: The brief meets the owner

## Status

Proposed, 2026-12-14, by the Nova persona run. It waits for Mark.

## Context

The morning brief lands on a cron schedule, `30 7 * * 1-5` by default.
The owner picks the time once, by guess. A brief that lands at 07:30
for an owner who first writes at 09:10 waits an hour and forty minutes,
and its news is older when they read it. A brief that lands after the
owner already wrote comes too late to plan the day with.

The history already knows when the owner wakes. The runtime keeps each
turn of the owner with the time it arrived (ADR 0039), and the rhythm
reads those times as a week (ADR `the-owner-sees-when-they-write`).
Nothing sets them beside the brief.

## Decision

- **One read.** A new owner read, `Request::BriefWait { days }`, answers
  with `Response::BriefWait { now_ms, days, partial, brief, wait }`.
  Twenty-eight days by default and ninety at most, as the rhythm.
- **The mornings.** The read takes the briefs that ran from the tick log
  (ADR 0025), at the time each was due, and keeps the first of each local
  day in the zone of the brief. A day with no brief has no row: a brief
  that did not run did not wait. So days before the install and days with
  the daemon off are not silent mornings. The first version walked the
  slots of `[brief] schedule` instead, and a moved brief rewrote each past
  morning (littleguy#413).
- **A moved brief.** The read also walks the slots of `[brief] schedule`,
  one step a day. A morning whose brief ran at another minute than the
  first slot of that date keeps its row, with the mark `moved`. It counts
  in the tally and in the median wait. It does not count in the median
  first turn, the median brief or the advice.
- **The log keeps the briefs.** The tick log keeps its newest 500 ticks,
  about ten days with a heartbeat each half hour. It keeps the newest 500
  briefs besides, so a window of 90 days finds its briefs. A log full of
  briefs that starts in the window sets `partial`.
- **The first turn.** The first turn of a morning is the earliest turn
  of the web or the CLI on that local date at or after 04:00, or at or
  after the brief when the brief comes earlier. A turn at 01:00 belongs
  to the night before. The read takes the turns of one day more than
  the window, so a window that starts between 04:00 and its first brief
  still sees the turns of that morning. A turn is what History calls one, as in the
  rhythm.
- **The wait.** A first turn after the brief waits the gap. A first
  turn before it means the owner wrote first. A morning with no turn is
  silent, but today is open until the owner writes: it counts as none of
  the three (issue #415). The answer counts each kind, and gives the median wait, the
  median first turn and the median brief minute. A median is the lower
  middle, so it is always a minute that happened.
- **The advice.** With five mornings or more that have a turn and a brief
  on the schedule of today, the suggested
  time is the median first turn less 15 minutes, down to a round five
  minutes. When it is 30 minutes or more from the median brief, the
  answer names it. When the schedule has one plain minute and one plain
  hour, the answer gives the `[brief] schedule` line to set, with the
  day fields of the old schedule kept. It gives the line alone, not a
  section: a pasted section would drop the `timezone`, `to` and `prompt`
  of the owner (issue #414). Otherwise it asks the owner to
  move the morning slot by hand.
- **It changes nothing.** The owner reads the line, edits `lg.toml` and
  runs `lg reload`. The read never writes the config and never changes
  what a tick may do.
- **The kernel.** `littleguy-core::brief_wait` holds the mornings, the
  medians and the advice. `formal/verus/src/brief_wait.rs` proves `wait`
  (the gap when the owner wrote after the brief, none when they wrote
  first) and `slot_before` (the slot never comes after the turn, lands on
  a round five minutes, and leads by at least 15 and less than 20
  minutes). Property tests check the slot and that each morning counts
  once.
- **The feature.** `brief-wait`, on by default, needs `rhythm`, whose
  purge check it shares, and `self-debug`, which writes the tick log. A build without it answers that the brief wait
  is off and has no Brief wait page.
- **The page.** `/brief-wait` on the loopback pages, linked from Manage,
  offers 14, 28 and 90 days: a table of the mornings, the tally, the
  advice and the line to paste. It needs no script.

## Consequences

- The read counts the turns of the web and the CLI only, as the rhythm.
  An owner who reads the brief on Slack and answers there shows silent
  mornings. A later change may count the paired chat ids too.
- A turn is not a read. An owner who reads the brief at 07:31 and writes
  at 09:00 shows a wait of 90 minutes. The first turn is the best mark
  the runtime keeps.
- A purge of old runs takes their turns. The answer sets `partial` as
  the rhythm does.
- After a move, the advice waits for five mornings on the new schedule.
  It never confirms a time that no brief ran at yet.
- A log from before littleguy#413 already lost its older briefs. After the
  upgrade, those mornings are missing, and the read does not know it.
- The tick log misses a brief that came due while the daemon was down and
  ran after its start. That morning has no row here or in `lg lately`.
- A brief that ran late, such as after a sleep of the machine, counts from
  the time it was due, as `lg lately` shows it.
- The advice is a mirror, not a rule: an owner may want the brief early
  on purpose, and the owner decides.
