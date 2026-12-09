# ADR: The owner looks back

## Status

Proposed, 2026-12-09, by the Nova persona run. It waits for Mark.

## Context

The Ahead page (ADR `the-owner-looks-ahead`) forecasts what wakes the
assistant next, and whether the armed heartbeat spends a model call. The
other half had no page. The daemon writes one row to the tick log (ADR
0025) for each tick that it saw end: the kind, the due time, the end and
a short outcome. Only the assistant read that log, through its
`recent_wakes` tool. So "what did littleguy do on its own last night, and
how much of it cost a model call?" had no answer for the owner short of
asking the assistant, which itself costs a model call.

## Decision

- **One read.** A new owner read, `Request::Lately { hours }`, answers with
  a tally of each kind of tick in the window and the newest ticks, newest
  first. It reads the tick log and changes nothing. It answers beside the
  loop (ADR 0038), as each read does. The window is one day by default,
  one hour at least and seven days at most. The list holds 50 ticks at
  most; the tallies count each tick of the window.
- **A tally per kind.** For each kind (`heartbeat`, `brief`, `reflection`,
  `follow-up`): how many ran, how many ended with no model call, and the
  longest one, in whole minutes from its due time to its end.
- **No model call, from the outcome.** The heartbeat precheck and the
  reflection start the outcome of a skipped tick with "skipped" and end it
  with "no model call". The kernel reads both. The outcome of a tick that
  ran starts with "ran" and may hold the answer of the model, so words in
  an answer never count. It adds no column to the tick log.
- **An honest window.** The tick log keeps its newest 500 rows. When it
  is full and its oldest row is still in the window, the answer sets
  `partial`, and both surfaces say that older ticks are gone.
- **A proved kernel.** `littleguy-core::lately` holds `minutes_after`,
  `in_window` and `count`. `formal/verus/src/lately.rs` proves that the
  minutes round down by less than one minute and never overflow, that a
  tick that ended now stays in the window, and that a tally never holds
  more quiet ticks than ticks and never counts down.
- **Two surfaces.** `lg lately [--hours N]` prints the list. The Lately
  page, `/lately`, linked from Manage and linking to Ahead, shows it with
  windows of 6, 24, 48 and 168 hours. It is a maud page on autumn-web, on
  loopback only, as each page.
- **A cargo feature.** `lately`, on by default, needs `self-debug` for the
  tick log (ADR 0026). A build without it answers the read with `off` and
  serves no page.

## Consequences

- The owner sees the record beside the forecast: Ahead says the next beat
  skips, and Lately shows how many beats skipped.
- The match ties the kernel to the words of two outcomes. A test in each
  place pins the words, and the kernel names them in two constants,
  `SKIPPED` and `NO_MODEL_CALL`.
- The times show in UTC, as the Ahead page does.
- A later step can price the window with the spend ledger (ADR
  `spend-of-an-agent`): the calls that the ticks spent, and what they cost.
