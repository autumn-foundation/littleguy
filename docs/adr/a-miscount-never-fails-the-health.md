# ADR: A miscount never fails the health

## Status

Superseded, 2026-12-24. AletheiaDB 0.5.0 counts a replayed version one time
(AletheiaDB#4072), so the `miscounted` flag is gone. A zerg that knows the
flag reads a missing one as false.

Accepted, 2026-12-16. Roadmap entry
[a-miscount-never-fails-the-health](../roadmap/a-miscount-never-fails-the-health.md).
It amends one decision of
[ADR: the memory recounts after a replay](the-memory-recounts-after-a-replay.md):
"the health names the cause". Its other decisions stay.

## Context

AletheiaDB 0.4.0 can count one version two times when it replays its
WAL (issue #228). The open then persists the indexes and opens again, one
time. On a Sprite, that recount did not repair the counters. Each health
read then failed with "the recount at open did not repair them". zerg
showed "zerg cannot read the memory", and the hourly sample of the
memory stopped.

Only two counts were wrong: the anchors and the deltas of the history.
The nodes, the edges, the vectors, the labels, the WAL and the disk were
all right. The memory itself worked. One cosmetic count took the whole
view of the memory away from the owner.

No release of AletheiaDB fixes the count yet. The engine bumps the
counter on each insert into its map of versions, even when the map
already holds that id. So the fix belongs in the engine.

## Decision

- **The health read never fails on the counters.** It answers with every
  count, and sets `versions.miscounted` when the anchors and the deltas
  do not add up to the versions.
- **A release build keeps its counts.** `stats()` answers there. The
  versions are the length of the map, which is right. The anchors and
  the deltas are the counters, which are not, and the flag says so.
- **A debug build reads the current state.** There `stats()` panics. lg
  catches the panic, and takes the nodes and the edges from the current
  state, which keeps no version counters. The versions and the WAL stay
  empty, and the flag is set.
- **Each reader names the miscount.** `lg memory` and the memory page of
  zerg say that the whole and delta counts are off, and cite issue #228.
  They never show the counts as if they were right.
- **The field is additive.** `miscounted` defaults to false, so an older
  zerg reads a newer lg, and a newer zerg reads an older lg.

## Consequences

- A store that the recount did not repair is visible again in zerg and
  in `lg memory`, and the hourly sample records it.
- The open still recounts one time, and still logs a warning when that
  fails.
- A debug build still prints the engine panic at each health read of a
  miscounted store.
- Remove the flag and the recount when the engine counts a replayed
  version one time.
