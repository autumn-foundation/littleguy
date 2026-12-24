# ADR: The owner sees when they write

## Status

Proposed, 2026-12-13, by the Nova persona run. It waits for Mark.

## Context

The heartbeat has quiet hours: `[heartbeat] quiet = "23:00-07:00"`
keeps it still at night. The owner sets them by guess, once, and the
guess drifts as their weeks change. A tick in an hour when the owner
never reads its news spends a model call that no one sees until
morning.

The history already knows the answer. The runtime keeps each turn of
the owner, with the time it arrived, until the purge of its run (ADR
0039). Nothing reads those times as a week.

## Decision

- **One read.** A new owner read, `Request::Rhythm { days }`, answers
  with `Response::Rhythm { now_ms, zone, days, partial, rhythm,
  heartbeat }`. Twenty-eight days by default, so each weekday counts four
  times, and ninety at most.
- **The grid.** The rhythm puts each turn of the window on a grid of
  seven weekdays, Monday first, by 24 hours, local to `[memory]
  timezone`. A turn is what History calls one: a user message of the web
  or the CLI. A Slack or Discord message is no turn here, as in History.
  The read takes only the arrival times, not the texts or the
  conversations.
- **The quiet hours.** The rhythm sums each hour of the day across the
  week and finds the longest run of hours with no turn, across midnight
  too. With fewer than 20 turns, most hours are empty by chance, so it
  names none. With turns on fewer than five local days, one long evening
  would read as a whole week, so it names none either. With turns on fewer than five local days, one long evening
  would read as a whole week, so it names none either. A run under four hours is no quiet. Of two runs of one
  length, the earlier start wins.
- **The advice.** With quiet hours and a heartbeat, the answer names the
  `[heartbeat] quiet` line that keeps the heartbeat still then, and the
  `timezone` line when the heartbeat runs in another zone. It gives the
  lines alone, not a section, so the other keys stay (issue #414). When the
  heartbeat already keeps exactly those hours, it says so. With no
  heartbeat, it names the hours alone.
- **It changes nothing.** The owner reads the line, edits `lg.toml` and
  runs `lg reload`. The rhythm never writes the config and never changes
  what a tick may do.
- **The kernel.** `littleguy-core::rhythm` tallies the grid and finds the
  run. `formal/verus/src/rhythm.rs` proves `cell` (each hour of each
  weekday has its own cell, which gives back its weekday and hour, and
  bad input has none) and `run_at` (a run never passes its bound, holds
  no turn in any hour across midnight, and a run that stops short stops
  at a turn). A property test checks that the chosen run is the longest.
- **The feature.** `rhythm`, on by default, needs `history`. A build
  without it answers that the rhythm is off and has no Rhythm page.
- **The page.** `/rhythm` on the loopback pages, linked from Manage,
  offers 14, 28 and 90 days. Each cell is shaded in five levels by its
  share of the busiest cell, the quiet hours show in the head of the
  grid, and the line to paste shows under it. It needs no script.

## Consequences

- The rhythm reads the turns of the web and the CLI only. An owner who
  writes only on Slack or Discord sees an empty grid. A later change may
  count the messages of the paired chat ids too.
- A purge of old runs takes their turns. The answer sets `partial` when
  the window starts before the kept days of `[runs] keep_days` and no op
  older than the window is left. It never asks the transcript of the
  oldest run: a clear of the transcript leaves no mark of a purge, so an
  empty transcript cannot tell one. A new install with a window longer
  than the kept days reads as partial too, and the text says turns "may
  be gone".
- Only a window longer than the kept days asks whether an older op is
  left. The default window of 28 days is shorter than the default 30, so
  it walks the history once. An earlier read looked for the time of the
  oldest op on every page, which took 45% of the VM steps of a rhythm.
  The search now stops at the first op that is old enough.
  `cargo xtask profile sql` measures it, and
  `docs/sql-profiles/rhythm-reads/` keeps the counters.
- Quiet hours are whole local hours. A run that ends at 06:59 reads as
  `07:00`.
- The advice is a mirror, not a rule: a heartbeat that also runs goal
  checks at night may need to run then, and the owner decides.
