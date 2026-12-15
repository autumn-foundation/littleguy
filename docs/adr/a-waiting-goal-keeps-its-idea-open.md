# ADR: A waiting goal keeps its idea open

## Status

Accepted, 2026-12-15. It amends ADR 0020 and ADR 0041. It fixes a gap
that issue 141 reports.

## Context

`propose_goal` refuses an idea that is not open. Before this ADR, nothing
kept the idea open while the goal waited:

- The assistant could conclude the idea with `conclude_idea`.
- The owner could drop the idea on the Ideas tab.

Then an accept, by the owner or by the council (ADR 0027), started the
goal. The accept promoted the idea only when it was open. So an active
goal came from an idea that stayed answered or dropped. The Ideas tab
showed the idea under Answered, with Reopen. After a reopen, the
assistant could propose a second goal from the idea.

## Decision

- **`conclude_idea` refuses an idea while a goal from it waits.** The
  refusal names the goal. The owner decides on the goal first.
- **A drop of an idea declines each goal that waits on it.** The owner
  says no to the idea, so the owner also says no to its goals. A later
  council vote cannot start them.
- **An accept promotes the idea in each status.** An older store can hold
  a waiting goal whose idea is answered or dropped. The accept repairs
  that row.
- **Two rules hold.** The idea of a waiting goal is never answered or
  dropped. The idea of an active, done or dropped goal is promoted. A
  property test in `littleguy_stores::plans` checks both rules over mixed
  owner and assistant calls.

## Consequences

- The Ideas tab never shows the idea of an accepted goal under Answered.
- An idea with a waiting goal stays open. A heartbeat with research on
  reads it until the owner decides on the goal.
- The Drop of an idea on the Ideas tab also declines its waiting goals.
  The owner cannot undo a decline.
- No schema change, and the start repairs no row. An older store can
  hold an accepted goal whose idea is answered or dropped. It can also
  hold a waiting goal whose idea the owner dropped. An accept of that
  goal, by the owner or the council, still starts it.
