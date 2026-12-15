# ADR: The wake chain survives a restart

## Status

Accepted, 2026-12-15. Fixes #131 and the two rough edges of #132.

It changes the bounds of
[ADR 0023: Wakes that the assistant books](0023-wakes-that-the-assistant-books.md).

## Context

ADR 0023 lets the assistant book 10 wakes since a person last wrote.
The daemon kept the time of that message in memory only. After a
restart, the time was 0, so the chain counted every wake in the table.
An install with 10 old wakes refused each unattended `wake` call until
the owner wrote again. The refusal gave the model a false reason.

The Snag session of #132 found two more problems:

- A cancelled wake used a place in the chain, but it never runs.
- The refusal did not say that a message from the owner starts a new
  chain.

## Options

1. **Keep the mark in `memory.db`.** The daemon writes it at each
   message of a person, and reads it at start.
2. **Read the last user turn of the transcript.** Ticks and camel
   replies are user turns too, so the reader must tell them apart.
3. **Start a new chain at each start.** A daemon that crashes in a
   wake tick and restarts gets a new chain each time. The bound then
   stops nothing.

## Decision

- **Option 1.** `wake_marks` (schema 29) keeps one row: the time that a
  person last wrote. The daemon writes it at each message of a person,
  when `[tools] plans` is on. A camel reply is no person, as before.
- **The wake tools start the chain from that mark.** The kernel
  `chain_start` picks the stored mark, or the time now when the file has
  no mark. It never goes back past the mark that the daemon holds.
  `formal/verus/src/wake_chain.rs` proves it.
- **A file with no mark gets the start time once.** An upgrade starts
  one new chain. Each later restart keeps the stored mark.
- **A cancelled wake is not in the chain.** Only a pending or done wake
  counts. A cancelled wake never runs a tick, so it cannot make the
  chain longer.
- **The refusal says what to do.** The next message of the owner starts
  a new chain. A cancel of a pending wake frees a place.

## Consequences

- The bound of 10 holds across a restart, and a restart never resets it.
- Each message of a person writes one row in `memory.db`.
- A failed write of the mark logs a warning. The message still runs,
  and the daemon holds the mark until it stops.
