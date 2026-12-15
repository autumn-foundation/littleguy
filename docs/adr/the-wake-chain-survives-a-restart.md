# ADR: The wake chain survives a restart

## Status

Accepted, 2026-12-15. Fixes #131. Changes one rule of
[ADR 0023](0023-wakes-that-the-assistant-books.md).

## Context

ADR 0023 limits a chain to 10 wakes booked since the last message of a
person. The daemon kept the time of that message in process memory only,
and the time started at 0. After a restart, the chain counted each wake
in the table. A store with 10 old wakes then refused each unattended
`wake` until the owner wrote. The refusal text was also wrong: it said
that the assistant booked 10 wakes since the owner last wrote.

## Decision

- **The store keeps the mark.** A one-row table `wake_chain` in
  `memory.db` holds the mark: the id of the last wake before a person
  last wrote. The daemon writes it before the op of each message from a
  person. A camel route is not a person, as before.
- **The mark is a wake id, not a time.** The chain counts the wakes with
  a larger id. Wake ids only increase, so a change of the clock does not
  open or close the chain.
- **The booking reads the mark.** `add_wake` reads the mark in the same
  transaction that counts the chain. The daemon and the tools share no
  mark in memory now.
- **With no mark, the next wake starts the chain.** A new file, or a file
  of an older version, has no mark. The first booking writes the id of
  the last wake as the mark. Thus the old wakes do not count. The bound
  applies from that booking.
- **A failed write does not stop the message.** The daemon logs it. The
  chain counts from the previous mark.

## Consequences

- A restart keeps the chain. A restart also does not start a new chain,
  so a daemon that restarts many times cannot book more than 10 wakes in
  a chain.
- Each message from a person updates the one row of `wake_chain`.
- The schema is version 29. An import copies `wake_chain` and the wake
  ids.
