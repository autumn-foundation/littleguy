# ADR: The runtime folds its log in steps

## Status

Accepted, 2026-12-28.

## Context

The daily snapshot (ADR `the-runtime-ships-a-daily-snapshot`) reached the
whole fleet on 2026-12-27 at 20:00 UTC. The logs of the next 18 hours show
what is left on the three agents with the largest runtime files, 2.7 GB to
3.7 GB.

- The engine found its runtime file busy 85 times. 80 of them ended inside
  a checkpoint of the replicator, and the other 5 inside a full copy, which
  starts with a checkpoint. Some ticks failed for it.
- These ships took 11 s to 75 s. The engine waits 5 s for the write lock.
- On `skills`, a write landed beside the checkpoint 3 times. The replicator
  then cannot prove that the write shipped, so it copies the whole file
  again. These were 3 of its 6 full copies.
- On `skills`, 345 s of its 430 s of slow store calls (2 s or more) came
  during a start or a full copy, or in the 10 minutes after one.

The replicator folds the WAL at 16 MiB with `wal_checkpoint(TRUNCATE)`. The
call holds the write lock while it copies up to 4,000 pages into the file
and syncs them.

## Decision

The thread that ships a runtime file folds its WAL in steps of 2 MiB
between two ships (`littleguy_stores::wal_steps`).

1. A read transaction pins the end of the WAL.
2. After a later commit, `wal_checkpoint(PASSIVE)` copies the pages up to
   the pin. It takes no write lock, so the engine goes on.
3. The pin goes, and the thread syncs the file. No lock is held.

The replicator still empties the WAL at 16 MiB. It then copies and syncs
only the rest. No pin is held during its tick, because a pin blocks it.

A step never folds the whole WAL. SQLite lets the next writer start a WAL
over once all of it is in the file. The replicator would lose its place and
copy the whole file. The commit after the pin always stays in the WAL, so
this cannot happen. `a_fold_of_the_whole_wal_starts_it_over` shows the
danger, and the other tests of the module show that the steps avoid it.

On a file of 1 GB on a fast disk, with 16 MiB of random page updates, the
lock was held 82 ms to 179 ms before, and 17 ms to 24 ms with the steps.

## Rejected

- **A smaller `max_wal_bytes`.** Each checkpoint gets shorter, but each one
  still syncs under the lock. More of them also give a write more chances
  to land beside one, and each such write costs a full copy.
- **A longer wait of the engine.** The drive would not fail, but the op
  would still stand still for up to 75 s.

## Consequences

- A page that changes in several steps is written once in each. The WAL is
  synced once more for each step.
- A burst that fills the WAL during one long ship still folds at once.
- Each fold goes in the log as "the runtime folded a part of its WAL", with
  its time.
- The time on a Sprite is not measured yet.
- This does not fix the slow store calls of `autumn-coder`. None of its 83
  calls of 2 s or more ran beside a checkpoint. 43 of them fell in the hour
  before a mutant run ended.
- A start of `lg serve` still copies the whole file.
