# ADR: The next wake names its kind

## Status

Accepted, 2026-12-12. Mark found that the zerg Wakes page lists no
heartbeat and does not tell one kind of wake from another.

## Context

zerg fires the timers of a Sprite that sleeps (zerg ADR 0003). Each hook
answer carries the next wake of the runtime in `x-lg-next-wake`, and zerg
sends `/hooks/tick` when it is due. zerg knew when, but not what: a
heartbeat, a slot of the brief, a reflection or a wake that the assistant
booked. So its timeline showed each one as "lg timer".

The daemon knows the wake that it armed, with its kind. The engine timer
of the assistant aims at that wake. Another timer of the engine, such as
the slot of a schedule, has no kind in the daemon.

## Decision

- **One more header.** Each hook answer carries `x-lg-next-wake-kind`
  beside `x-lg-next-wake`. It holds the word of the tick log (ADR 0025):
  `heartbeat`, `brief`, `reflection` or `follow-up`.
- **Only a sure kind.** The header is set only when the next wake of the
  runtime is the armed wake: at its time, or at most one minute after it,
  since the engine books its timer a moment after the arm. A timer before
  the armed time, such as the consolidation slot, is another timer. Then
  the header is absent, and zerg shows a timer with no kind.
- **The stream too.** The status line of a streamed owner call carries
  the same word as `next_wake_kind`. It is left out when it is absent, so
  an older zerg reads the line as before.
- **Not a feature.** The header reads state that every build has. A build
  without the heartbeat never names one.

## Consequences

- zerg labels each coming timer and each tick that it sends with its kind
  (zerg ADR `wakes-show-their-kind`).
- An older zerg ignores the header.
