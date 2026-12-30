# ADR: A cancelled wake leaves the chain

## Status

Accepted, 2026-12-15. Fixes two problems of #132. It changes the bounds
of [ADR 0023: Wakes that the assistant books](0023-wakes-that-the-assistant-books.md),
and builds on [ADR: the wake chain survives a restart](the-wake-chain-survives-a-restart.md).

## Context

ADR 0023 lets the assistant book 10 wakes since a person last wrote.
Issue #132 found two problems:

- A cancelled wake used a place in the chain, but it never runs.
- The refusal said "Wait for them". It did not say that a message from
  the owner starts a new chain. A model that relays it gives the owner
  no next step.

## Decision

- **A cancelled wake is not in the chain.** Only a pending or done wake
  counts. A cancelled wake never runs a tick, so it cannot make the
  chain longer.
- **A due wake does not cancel.** It ran or runs now. Without this rule,
  each tick cancels its own wake and books the next, and the chain never
  ends. `cancel` of a due wake answers `"cancelled": false`, with a
  `reason` (issue #689).
- **The refusal says what to do:** "That is the limit of one chain. The
  next message of the owner starts a new chain". It does not ask the
  model to cancel a wake, because a wake can belong to a job or the
  fleet.

## Consequences

- The bound counts the wakes that run, as an owner reads "10 wakes".
- A tick cannot cancel a fleet wake, because a fleet wake is due at once.
