# ADR: The memory log syncs on the write

## Status

Accepted, 2026-12-20. A Bolt performance run measured the idle second.

## Context

The memory of `lg serve` lives in AletheiaDB (ADR 0047). Each write goes
to a write-ahead log first. The engine default for that log is group
commit: a write appends its frames, then waits for a flusher thread to
sync them. The flusher wakes every 10 ms (`flush_interval_ms`), or at once
when 200 writes wait. It wakes on its timer whether or not a write waits.

One daemon is the only writer of its memory directory (ADR 0001 and the
directory lock). It writes a few times a message: the episode append, the
facts of a pass, the fill of an embedding. So a batch of the group commit
holds one write, and the timer finds nothing to do almost every time.

`cargo xtask profile daemon --messages 1 --idle 60` against `--idle 0`
put a number on it. One idle second cost 369K instructions, and the
flusher took 234K of them (63%): 5,978 wakes in the run, 14.6M
instructions. `strace -f -c` of an idle `lg serve` for 40 s counted
10,826 system calls, and 4,962 of them were futex calls, 4,001 of them
timeouts of the flusher wait.

## Decision

The memory store opens its log in the synchronous mode of the engine
(`[wal] durability_mode = "Synchronous"`, set in `db_config` of
`littleguy-stores/src/aletheia/mod.rs`). A write then syncs its own frames
on its own thread, and the engine starts no flusher thread.

The guarantee stays the same. In both modes a write returns only once its
frames are synced to disk. The plugin runs each write on a blocking
thread of tokio, so the sync never holds an async worker. The durable
fleet template is the same config (`fleet_template`), so a fleet memory
directory syncs the same way.

The throwaway copies of `explore` (`aletheia/projection.rs`) keep the
engine default. A copy lives for one call.

## Alternatives

| Option | For | Against |
|---|---|---|
| Keep group commit | Batches many writers | One writer here: a batch holds one write, and the timer runs all day |
| Group commit with a longer interval | Fewer wakes | Each write waits up to the interval; the timer still runs |
| Async mode | No wait for a sync | A write returns before its frames are on disk: a crash loses it |
| **Synchronous** | No thread, no timer; a write waits for its own sync only | Two writes at once sync one after the other |

## Consequences

- An idle second no longer pays for the flusher. With the same harness the
  summary prints `memory flusher: none`.
- A write no longer waits for the next wake of the flusher, up to 10 ms.
  It waits for its own sync.
- Two writes at the same moment sync one after the other. The daemon
  writes a few times a message, so this costs nothing that a person sees.
- The memory health shows the mode as `synchronous` (`lg memory`).
- A later engine that changes the mode name fails the config check of the
  plugin at open, and the test
  `a_store_on_disk_syncs_its_log_on_each_write` fails too.
