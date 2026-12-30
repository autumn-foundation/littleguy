# ADR: An undone wake asks no model

## Status

Proposed, 2026-12-30. Fixes issue #688. It builds on ADR
`a-booked-wake-takes-back-its-own-write`.

## Context

Under `[reversibility] mode = "enforce"`, the owner can take back a wake
that the assistant booked, also when it is due already. The store then
cancels the wake. But the engine timer stayed, and a follow-up ran. It
spent a model call, and its prompt said that a wake is due when none is.

The plan keeps the arm of a due wake until its tick ends. Issue #584
needs that: the tick can be open, and its answer must keep its kind. Issue
#585 needs it too: the daemon must see that the tick ran, or a booked wake
runs twice.

## Decision

- **The tick asks first.** A follow-up arm sets the precheck of the
  engine, as a heartbeat and a reflection do. The precheck runs the tick
  only while a booked wake up to the time of the tick waits. Else the tick
  ends with no model call.
- **The arm stays.** The rules of #584 and #585 do not change. The skipped
  tick counts as a tick, so the plan arms the next wake, or stops the
  timer.
- **The time is the time of the arm.** The daemon gives it to the precheck
  with each arm (`wake::TickTime`), and from the engine timer after a
  restart. The tick ends the wakes up to the same time, so the two never
  differ. The clock of the host has no part in it.
- **A doubt runs the tick.** With no store, no known time or a failed read,
  the tick runs. A lost wake is worse than a spare model call.
- **The tick log says why.** The row reads `skipped by the precheck: no
  booked wake is due; no model call`, so `lg lately` counts it as a tick
  with no model call.

## Consequences

- An undone wake costs one read of the store and no model call.
- When another wake came due after the undone one, it runs about a minute
  after the skipped tick, once.
- A follow-up that an older `lg` armed has no precheck. The first start of
  this version arms a waiting wake again. One that is due already runs as
  before.

## Alternatives

- **Drop the due arm at the undo.** The plan cannot tell an open tick from
  a tick that waits behind the op of the owner. A wrong guess brings back
  #584 or #585. Rejected.
