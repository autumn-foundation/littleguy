# ADR: The memory recounts after a replay

## Status

Superseded, 2026-12-24. AletheiaDB 0.5.0 counts a replayed version one time
(AletheiaDB#4072), so lg no longer recounts. The recount, its kernel and
its proof are gone. The tests that replay a full WAL stay.

Accepted, 2026-12-15. Roadmap entry
[the-memory-recounts-after-a-replay](../roadmap/the-memory-recounts-after-a-replay.md).
Issue #228: `lg memory` panicked after a replace and a restart.
Amended by
[ADR: a miscount never fails the health](a-miscount-never-fails-the-health.md):
the health read answers and marks its version counts.

## Context

AletheiaDB 0.4.0 keeps a count of anchors and of deltas next to its map
of versions. A full replay of the WAL sometimes counts one version two
times. Then a debug check in `stats()` fails. A debug build panics, and a
release build gives counts that are too high.

The memory next to `lg.db` does not persist its indexes when `lg serve`
stops. On the memory fleet, a crash does not persist them. In both cases,
the next start replays the full WAL. A replace, then a restart, is
sufficient to cause the fault.

A restore from the persisted indexes counts each version one time.

## Decision

- **The open recounts.** After a file store opens, lg reads the
  counters. When they disagree, lg persists the indexes and opens the
  store again. The second open restores the indexes.
- **An open recounts one time at most.** When the counters still
  disagree, lg logs a warning and keeps the store. The kernel
  `littleguy_core::recount` decides each step, and
  `formal/verus/src/recount.rs` proves it.
- **A failed persist keeps the store open.** The counters break only
  the health read. They do not stop the memory.
- **Both opens recount.** The open next to `lg.db` and the open on the
  memory fleet use the same step, `aletheia::open_counted`.
- **The health names the cause.** When the counters disagree, the
  health read names issue #228. It never panics. (Amended: it answers,
  and marks its version counts, rather than failing.)

## Consequences

- A replace, then a restart or a crash, no longer breaks `lg memory`.
- A start that recounts persists the indexes and opens again. On the
  fleet, it also ships one more generation.
- A debug build prints the engine panic at the open. lg catches it. When
  the recount fails, each health read prints it again.
- Remove the recount when the engine counts a replayed version one time.
  That fix belongs in AletheiaDB.
- A persist when `lg serve` stops, for the memory next to `lg.db`, is a
  different change. It makes a start faster, but a crash still replays
  the full WAL.
