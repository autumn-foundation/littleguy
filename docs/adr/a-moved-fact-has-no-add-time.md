# ADR: A moved fact has no add time

## Status

Accepted, 2026-12-08. Fixes issue 129. Amends
[ADR 0047](0047-memory-on-aletheiadb.md) and
[ADR 0061](0061-the-owner-reads-a-recall.md).

## Context

The first start on AletheiaDB moves the memory blocks of `memory.db`
into `memory.aletheia` (ADR 0047). `memory.db` keeps no time for an
entry. The move stamped each fact with the time of the move. So a
`recall` with an `as_of` before the move found nothing, and each hit
showed the move time as its add time. For the assistant, "I did not
know" and "I knew, but before the move" looked the same.

## Decision

- **The move writes each fact as undated.** The `Fact` node gets
  `undated: true`. Its `added_ms` is the time of the move: the latest
  possible add time. A fact that an edit adds later has no mark, and a node
  with no mark is dated, as before.
- **One rule decides as-of.** `littleguy_core::as_of::held`: no fact is
  held at or after its end, a dated fact is held from its add time, and
  an undated fact is held at each time before its end. Verus proves the
  rule (`formal/verus/src/as_of.rs`).
- **A hit says so.** `Recalled::undated`, the tool row `"undated": true`
  and the owner hit `undated` mark the fact. `"at"` stays the time of
  the move.
  `lg recall` prints `at or before <time>`.

Alternatives that we did not use:

- Add time 0. As-of works, but the hit shows 1970: a false time.
- A time from `memory.db`, such as the file time or the first episode.
  Neither is the add time of an entry.
- Only a note in the tool description. The as-of search still finds
  nothing.

## Consequences

- An as-of before the move finds each moved fact that the memory still
  held then. The assistant can tell "I knew it before the move".
- An as-of before the owner had any memory also finds the moved facts.
  The hit says `undated`, so the assistant knows that the fact was added
  at or before its time.
- A move to new embeddings copies each property, so the mark stays.
- A directory that moved before this change keeps the move time. No
  record tells a moved fact from a fact that an edit added later.
- A memory clear removes the node of a fact. So, as for a dated fact, only
  the temporal vector index finds a moved fact after a clear, and only
  back to its oldest snapshot.
