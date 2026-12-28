# ADR: One commit fits the memory log

## Status

Accepted, 2026-12-24. Roadmap entry
[one-commit-fits-the-memory-log](../roadmap/one-commit-fits-the-memory-log.md).
Issue #493: the first start on AletheiaDB failed on each try.

Amended 2026-12-27: AletheiaDB 0.6.0 takes a commit that is larger than its
stripe (AletheiaDB#4106). Only the limit of a transaction, 50 000
operations, stays. The setting stays, because the store has one writer and
the memory use is the same. The chunks stay below both limits.

## Context

The move from `memory.db` writes every row in one transaction, so a crash
never leaves half a memory. AletheiaDB keeps the entries of its
write-ahead log in 16 stripes of 1 024 entries. One commit uses one
stripe, because one thread writes it. A commit of more than 1 024 entries
fails before it writes anything.

An owner with 1 047 rows in `memory_edits` is over that limit. The limit
holds in both log modes, group commit and synchronous. It also stops a
large clear, a new embedding model and the write of the edges of an older
directory. The code took the limit of a transaction, 50 000 operations,
as the only one.

## Decision

- **One stripe of 16 384 entries.** `log_settings` in
  `littleguy-stores/src/aletheia/mod.rs` sets `num_stripes = 1` and
  `stripe_capacity = 16384`. The total size stays the same, so the memory
  use does too. The store has one writer at a time, so more stripes give
  nothing.
- **The move stays one transaction.** One scope keeps at most 4 096 edit
  keys, so a move fits.
- **Writes that grow with the age of the memory go in chunks** of at most
  10 000 nodes: the vectors that a new model takes off, the ended facts
  and the old episodes of a clear. Each of them can run again after a
  crash.

## Alternatives

| Option | For | Against |
|---|---|---|
| Move in chunks | No limit | A crash leaves half a memory, so the move needs a journal |
| 16 stripes of 16 384 | Room for more writers | 16 times the memory, and one writer |
| **One stripe of 16 384** | One setting, the same memory, one transaction | A move of more than 16 382 rows still fails, and its error gives the counts |

## Consequences

- A start that failed on this limit moves the memory at the next start.
  `memory.db` did not change, so nothing is lost.
- The throwaway copies of `explore` keep the engine default. They write
  1 000 entries at a time.
