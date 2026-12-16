# ADR: A busy runtime drives again

## Status

Accepted, 2026-12-16. Mark asked for the three fixes after an op on a
Sprite failed with `database is locked` on 2026-12-15.

## Context

On 2026-12-15 the owner asked the assistant to open a test PR. The op ran
for about 30 s and called three tools. Then the request failed with
`sqlite error: database is locked: Error code 5`, and the answer was lost.

- The prefix `sqlite error:` is the error of the engine
  (`autumn-harvest-sqlite`). So the write that failed was a write of the
  engine to its runtime file, not a write of the stores.
- The engine waits 5 s for the write lock of its file
  (`busy_timeout = 5000`). Then it fails with `SQLITE_BUSY`.
- lg reads the runtime file over read-only connections: the run log, the
  conversations and the entity state. In WAL mode a reader never blocks
  the writer.
- The only other writer is the replicator of autumn-web (ADR 0053). Its
  `wal_checkpoint(TRUNCATE)` holds the write lock while it copies the WAL
  into the main file and syncs it. Its own busy timeout of 1 s bounds only
  how long it waits to start.
- On a Sprite one sync has taken 1.5 s, and one file operation stalled an
  INSERT for 180 s. Two minutes before the failure, the whole process
  stood still for 70 s.

The cause is likely a slow checkpoint, but nothing proved it. The engine
connection is not on the slow page, and the replicator does not time its
checkpoint. The failed op also showed a second problem: `propose_branch`
refused a call with no `message` with "`message` is a string". The model
needed two calls to find the gap.

## Decision

1. **A busy drive runs again.** Each drive of the engine goes through
   `daemon::busy::drive`. A drive that fails with `SQLITE_BUSY` runs again
   after a pause, as `littleguy_core::busy_drive` decides. A drive runs four
   times at most. The pauses are 0.5 s, 1 s and 2 s.
   `formal/verus/src/busy_drive.rs` proves these bounds. A new drive is
   safe: the engine rolled the failed write back, and the drive replays the
   run from its last commit. An activity whose result was not committed
   runs again. That is the at-least-once rule of the engine after a crash.
2. **Each busy drive goes on the slow page.** It shows the wait, the drive
   number and the size of the WAL at that time, under the database
   `runtime`.
3. **Each ship that checkpoints is timed.** The ship loop of lg times each
   tick of the replicator. A tick that checkpointed, or that took a new
   snapshot, goes in the log with its time and bytes. A slow one goes on
   the slow page too. The time of the whole tick is an upper bound of the
   hold of the lock, because the upload holds no lock. A busy drive and a
   slow checkpoint at the same time confirm the cause.
4. **A tool refusal names the gap.** `littleguy_core::tool_args::text`
   reads a required string field. A missing field answers "`message` is
   missing: give it as a string". A field of another type names its type.
   Each tool that reads a required string uses it.

## Consequences

- A slow checkpoint now costs the op a few seconds, not its answer.
- A drive that stays busy for four tries still fails, after about 25 s.
  The error is the same as before.
- A model call whose result met a busy file runs again, and costs again.
- The checkpoint time is an upper bound. A precise hold time needs the
  replicator to time its checkpoint. That is a change to autumn-web.
