# ADR: The owner looks ahead

## Status

Proposed, 2026-12-08, by the Nova persona run. It waits for Mark.
Amended 2026-12-16 (issue 237): the nightly memory pass is on the list. A
hidden character of a text shows as a mark. With `[tools] plans` off, the
daemon arms no booked wake and ends none.

## Context

The assistant wakes on its own for five reasons:

- a wake that it booked with `wake_me` (ADR 0023), in the `wakes` table;
- the check of an active goal (ADR 0020), in the `goals` table;
- a slot of the morning brief, in `[brief]`;
- the nightly memory pass, in `[memory] consolidate`, as an engine
  schedule;
- the heartbeat, in `[heartbeat]` and the wake plan of the daemon.

Each lives in its own place. The owner sees the goals on the Goals tab and
nothing of the rest. A booked wake shows only to the model, through
`list_plans`. The heartbeat precheck skips a tick with no model call when
no goal is due and no idea waits, but nothing tells the owner which beat
will spend a call. So "what will littleguy do tonight, and what will it
cost?" had no answer short of the logs.

## Decision

- **One list.** A new owner read, `Request::Ahead { hours }`, answers with
  each wake in a window, the soonest first, and the time of the engine
  timer. It reads the stores and the config, and changes nothing. It
  answers beside the loop (ADR 0038), so a running heartbeat does not hold
  it. The window is two days by default and seven days at most, as far as
  a booked wake may be. The list holds 50 entries at most, and 14 brief
  slots at most.
- **A goal check is a due time, not a wake.** The wake plan arms only
  booked wakes, brief slots, reflections and heartbeats. A goal check runs
  in the first heartbeat at or after its due time. So the list marks it
  "goal due, checked at the next heartbeat", and leaves it out with no
  heartbeat, where nothing runs it.
- **A booked wake shows only with goals and ideas on.** The daemon arms a
  booked wake only with `[tools] plans`, so the list follows that rule.
  A reload that turns plans off takes the armed wake off the timer. A
  tick ends the booked wakes only when its arm held one, so a tick with
  plans off ends none. The wakes stay pending, and a reload that turns
  plans on arms them again. A sooner booked wake does not replace an
  armed reflection, which comes at the soonest time.
- **The memory pass shows.** It is an engine schedule, so it sets the
  engine timer too. The list shows each run of `[memory] consolidate` in
  its zone, when `memory.enabled` is true. So each time of the engine timer has an
  entry. It has no forecast: the pass asks the model only when new
  episodes wait.
- **A hidden character shows as a mark.** The model writes the text of a
  booked wake. The CLI, the page and the calendar file show each hidden
  character of it as a `<U+XXXX>` mark (`littleguy_core::code_text`). So a
  bidi override cannot reverse the line. The CLI also marks a line feed
  and a tab, so the text cannot add a line to the list.
- **The heartbeat shows when it is armed.** The wake plan aims the one
  engine timer at the earliest wake, and each other wake that runs arms
  the heartbeat again. So only the armed beat has a fixed time. The list
  shows that one, and the setting of the heartbeat above the list.
- **A forecast for the armed beat.** The kernel `beat_spends` decides as
  the precheck does: a goal check due by the time of the beat, or an open
  idea with research on, spends a model call. With goals and ideas off the
  precheck has no store and always runs, so the list says so. It is a
  forecast: a goal or an idea that comes before the beat changes it.
- **A proved kernel.** `littleguy-core::ahead` holds `minutes_until`,
  `in_window` and `beat_spends`. `formal/verus/src/ahead.rs` proves that
  the minutes round up by less than one minute and never overflow, that a
  wake that has come stays in the window, and that the forecast matches
  the precheck rule.
- **Two surfaces.** `lg ahead [--hours N]` prints the list. The Ahead page,
  `/ahead`, linked from Manage, shows it with windows of 6, 24, 48 and 168
  hours. It is a maud page on autumn-web, on loopback only, as each page.
  An empty `hours` value is the default window.
- **A cargo feature.** `ahead`, on by default, needs `plans` and
  `followups` for their stores (ADR 0026). A build without it answers the
  read with `off` and serves no page.

## Consequences

- The wake plan exposes the time of its armed wake to the view of the
  reads. That is one field, and it reads only.
- A reflection after a consolidation pass is not on the list: it comes as
  soon as the engine allows, so it has no time to show ahead.
- The list reads the timers that the daemon published last. After a wake
  tool call, the daemon arms the timer again in about one second. A read
  of the list in that second shows the old timer.
- The times show in UTC, as the SQL page does. The clock zone of the
  owner (ADR 0065) could show them in local time later.
- A later step can sum the forecast over a day: "the heartbeat spends 6
  calls tonight", with the spend ledger (ADR `spend-of-an-agent`) for a
  price.
