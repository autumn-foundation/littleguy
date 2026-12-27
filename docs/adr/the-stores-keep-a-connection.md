# ADR: The stores keep a connection

## Status

Accepted, 2026-12-26. Mark sent the slow list of an agent on a Sprite and
asked for a fix.

## Context

The slow list showed lookups by key that took 0.1 s to 5 s, and commits
that took 0.7 s and 10 s. The plans were right: each lookup used its index.
Three things of littleguy made the calls depend on a slow machine.

- **Each store call opened a connection.** A fleet agent keeps its stores
  in the tenant database (ADR `durability`). Each call opened the file,
  set four pragmas, read and parsed the schema, and started with an empty
  page cache. A lookup by key then took 503 µs with a warm disk cache,
  against 4 µs on a kept connection. With the disk cache dropped it took
  2.5 ms against 0.08 ms. A Sprite with a slow disk multiplies that.
- **The first read of a new run walked its events.** The state reader
  walked back to the newest snapshot. That took 566 ms here.
  autumn-harvest 0.12 keeps that snapshot in one row
  (`harvest_entity_state`), and littleguy did not read it yet.
- **A build ran beside the daemon at the same priority.** The mutant gate,
  `run_code` and the jobs run on the machine of `lg serve` on the `host`
  backend. The commit of 10 s was the one that ends a mutant run, and a
  checkpoint blocked the engine for 18 s in the same minute.

`synchronous = NORMAL` does not make a commit free of a sync. The first
commit after a checkpoint that empties the WAL syncs the header of the
WAL. A trace of the system calls shows it. The replicator empties the WAL
often. On a machine with three heavy writers, one sync of 4 KB took 734 ms
at the median, against 0.6 ms on an idle one.

## Decision

1. **The stores keep one connection to the tenant database.** It is the
   rule of ADR `the-owner-reads-keep-a-connection`, and both use
   `kept_connection::KeptConnection`. A call takes the connection and gives
   it back. A call that finds it taken opens its own, so no call waits for
   another. A call that fails closes its connection. `impl Drop for Daemon`
   closes it for good, because the fleet must close its file last.
   A side thread (ADR `a-littleguy-has-side-threads`) shares the
   connection of the main chat, so its own close leaves it open.
2. **The state reader reads the projection.** It takes the row when a
   running run wrote it. Otherwise it walks the events, as before.
3. **Code on the `host` backend runs at the lowest CPU priority.** The
   process group gets nice 19. The code still gets each idle core. With 16
   busy processes on 4 cores, a piece of 3 ms of work took 29 ms at the
   95th percentile, and 9 ms with this change.
4. **The arms of a mutant run go on the blocking pool.** They hold
   gigabytes, and the removal ran on a worker thread of the daemon.
5. **A slow entry says what the machine was short of.** The watch thread
   reads `/proc/pressure` each second. A slow entry shows how much of its
   time some task waited on the disk, a core or memory. A kernel without
   these files shows nothing.

## Rejected

- **`synchronous = OFF`.** It would take the last sync out of a commit. A
  power loss after a checkpoint could then replay old frames over newer
  pages, and break the file.
- **A sync loop during a build**, so that few dirty pages pile up. With
  bursts of 700 MB, it made the 95th percentile of a sync worse: 11.7 ms
  against 1.3 ms.
- **`ionice` for a build.** With three heavy writers, a sync still took
  559 ms at the median. The kernel writes the pages later, outside the
  process.
- **A paced removal of the arms.** The removal of 4 GB did not slow a sync
  on the test machine.

## Consequences

- The measurements come from a cloud machine, not from a Sprite. The
  pressure on the slow list shows what holds a Sprite.
- A build that fills the disk queue still slows a commit. Only less
  writing beside the daemon, or another machine, fixes that. A project
  with a Sprite of its own builds there. The mutant gate does not.
- The daemon holds one more connection, with a page cache of at most 2 MB.
