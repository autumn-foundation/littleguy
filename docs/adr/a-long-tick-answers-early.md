# ADR: A long tick answers early

## Status

Accepted, 2026-12-28. It changes how `/hooks/tick` and `/hooks/wake` of
ADR 0051 answer.

## Context

Both hooks held the request open until the runs of the agent blocked. An
agent that codes can work for an hour in one tick. zerg cut each call after
300 seconds, called the tick failed, and tried again. Each retry queued one
more tick behind the first one.

On 2026-12-27 one tick of `autumn-coder` ran for 53 minutes. zerg logged
five failed ticks, and the wake check of a working agent failed three times.

A longer bound in zerg is not enough on its own. Command links to a project
Sprite ended about 300 seconds after they opened. Fly does not document
that, and no measurement says whether a plain request to a Sprite ends at
that age too.

## Decision

- **A hook answers after 4 minutes at the latest.** When the tick still
  runs, the answer is `200 still working`, and its next wake is now. So zerg
  asks again on its next sweep. The status is 200 because zerg takes no
  other status as an answer. This works with each zerg release.
- **The next call joins the open tick.** It queues no second one.
- **A tick that is open for 2 hours answers 500.** So an agent whose loop
  hangs still fails its wake check. A tick that found the job queue full
  for the whole 4 minutes answers 504, because nothing waits or runs for it.
- **A wake answers 200 only once it is booked.** When the loop is busy for
  the whole 4 minutes, the hook answers 504 and zerg keeps the wake. A retry
  has the same id, so it books no second wake.

The job loop holds a Sprite task while a job runs (ADR
`background-work-holds-the-sprite`), so the Sprite does not pause between
two calls.

## Alternatives

- **Send bytes during the wait.** A limit on the age of a link cuts it
  anyway.
- **Only a longer bound in zerg.** It depends on a proxy that nobody
  measured.
- **Answer at once and work after.** zerg would then learn of no failed
  tick, and the answer would not carry the next wake.

## Consequences

- A long tick shows as one delivered tick for each 4 minutes on the Wakes
  page of zerg.
- A hung loop fails its check after 2 hours, not after minutes. A stopped
  or unreachable agent still fails at once.
- zerg reads the cost of a CI wake when the wake answers. For a wake that
  works for more than 4 minutes, the estimate misses what comes later.
