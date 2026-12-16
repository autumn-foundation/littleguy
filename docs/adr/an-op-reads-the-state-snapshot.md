# ADR: An op reads the state snapshot

## Status

Accepted, 2026-12-16. A Bolt performance run measured the two state
reads of each op.

## Context

Each op of a message reads the committed state of the assistant twice:
once before the send, and once after the drive (`Daemon::op_steps`).
Both reads were runtime queries (`autumn_harvest_agent::sqlite::state`).
A query on the SQLite runtime loads the run, decodes its events, and
replays the agent workflow up to its wait. Then it answers with the
state that the replay published.

Callgrind on `cargo xtask profile daemon --messages 45 --idle 60`
counts 3.86M instructions per op for the two reads. That is 10.8% of an
op.

The engine records the same state as a snapshot side effect at the start
of each run and after each op (`autumn_harvest::entity`). The query
publishes the state of the newest snapshot, so the two agree. The reads
beside the loop already read the snapshot (ADR 0038,
`runtime_state::StateReader`). The reader walks only the events after its
last read.

## Decision

`Daemon::op_state` reads the state for an op. It asks the snapshot
reader of the daemon first (`reads::committed_state`). It falls back to
the runtime query when the reader has no answer:

- no running run, such as before the first op;
- a run with no snapshot yet, or a snapshot that the engine left out
  because it is too large or too deep;
- a failed read, which the reader logs at debug.

The other reads of the state stay queries. They serve a decision, a
wake, a clear or a restart. In the profile above they run twice in all,
against 90 reads of the ops.

## Consequences

- An op costs 7.6% fewer instructions (35.75M to 33.03M at 45
  messages). The state read falls from 3.86M to 1.14M per op.
- The reader holds a read-only connection of its own. It reads the WAL
  pages that the runtime wrote, so a 45-message run makes 597 more
  `pread64` calls, and 1,245 fewer `fcntl` calls. The `fsync` count does
  not change.
- A connection that cannot write cannot checkpoint the WAL. So the
  readers of the runtime database close when the daemon drops, before
  the runtime does (`impl Drop for Daemon`). The runtime closes last and
  removes its WAL, so a later move of the file finds none (ADR 0048).
  The test `a_stopped_daemon_leaves_no_wal_after_an_op` checks it, and so
  does the durability test `an_f1_host_moves_its_runtime_into_the_root_and_keeps_its_runs`.
  An owner read beside the loop after the stop can still open the shared
  reader again. The stop aborts those tasks first.
- The test `an_op_reads_the_state_that_the_runtime_gives` checks that the
  state of an op equals the state of the query after messages, a tick
  and a clear, and that the snapshot answered.
- When autumn-harvest offers a state read without a replay on the
  SQLite runtime, the daemon can drop the reader and the fallback.
