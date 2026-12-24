# ADR: The owner reads the diary

## Status

Proposed, 2026-12-10, by the Nova persona run. It waits for Mark.

## Context

Two records of the daemon never met. The cost ledger of the runtime
holds one row for each model call, with its cost and its time (ADR
`spend-of-an-agent`). `lg spend` sums it by model for a window. The tick
log holds one row for each tick that ran on its own, with its outcome
(ADR `the-owner-looks-back`). `lg lately` tallies it by kind.

Neither answers the question an owner asks of a bill: "which day was
expensive, and was it me or the heartbeat?" A sum by model hides the
day. A tally of ticks hides the cost. And both read windows of hours
back from now, not the days of the owner, which start at the owner's
midnight.

## Decision

- **One read.** A new owner read, `Request::Diary { days }`, answers
  with `Response::Diary { now_ms, zone, partial, days }`: one row for
  each of the last `days` local days, today first. Seven days by
  default, thirty at most, the length that `[runs] keep_days` keeps by
  default. Each row holds the model calls of the day, the cost of the
  priced calls, the count of unpriced calls, the ticks that ran and the
  ticks that ended with no model call, and a bar.
- **The days of the owner.** A day runs from one local midnight in
  `[memory] timezone` to the next, so a day of a clock change has 23 or
  25 hours. Each bound is the start of its own day, so in a zone that
  skips its midnight, such as Santiago, that day starts at 01:00 and the
  day before it ends there. A zone that the tz database lost reads as UTC.
- **The ledger in slots.** The ledger read groups the rows of the window
  in slots of a quarter hour, with one fixed query on the index of
  `recorded_at`. Every offset of the tz database is a whole quarter hour,
  so no slot crosses a midnight. Thirty days are 2,880 slots at most, so
  the read never carries one row per call.
- **Calls outside the ledger count.** Each eval trial of a skill or a
  prompt runs on its own temporary database, and a vet or a task skill
  calls the model outside a run. These calls miss the ledger of the
  runtime, so a store keeps their usage. The diary adds them in the same
  slots. The spend and the diary read one list,
  `littleguy_stores::off_ledger::ALL`, so a new store reaches both
  (ADR `a-skill-proves-its-gain`).
- **The bar.** The bar of a day is its share of the busiest day, in whole
  percent, rounded up so a day that spent anything shows. It measures the
  cost, or the calls when no day has a price, as with the offline model.
- **The kernel.** `littleguy-core::diary` sums the slots and the ticks
  into the days. `formal/verus/src/diary.rs` proves `in_day` (a moment
  falls on one day at most), `add` (a sum stops at the top and never
  loses a call below it) and `share` (the bar stays in 0 to 100, is 0
  for nothing and at least 1 for anything, and fills for the busiest
  day). The tally of ticks reuses `lately::count`, so quiet ticks never
  pass the ticks.
- **A read beside the loop.** The read opens the runtime database read
  only through the run log and reads the tick log of the stores. It never
  waits for a run and changes nothing. Only the owner may.
- **The feature.** `diary`, on by default, needs `self-debug` for the
  ledger read and the tick log. A build without it answers that the
  diary is off and has no Diary page.
- **The page.** `/diary` on the loopback pages, linked from Manage and
  to Lately, offers 7, 14 and 30 days, and draws each bar as a `meter`,
  with no script.

## Consequences

- The cost of a day counts every model call, the owner's and the
  ticks'. The diary does not split the cost of a day between them: the
  ledger does not say which op a call served. The tick counts beside it
  show when a costly day was a busy day of ticks. A later change may tag
  each ledger row of a tick through the trace of its run.
- The tick log keeps its newest 500 rows. When it is full and its oldest
  row falls inside the diary, the older days show fewer ticks than ran,
  and the answer sets `partial`.
- The ledger keeps the rows of the runs that `[runs] keep_days` keeps. A
  diary longer than that shows empty days at its end.
