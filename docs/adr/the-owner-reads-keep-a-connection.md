# ADR: The owner reads keep a connection

## Status

Accepted, 2026-12-22. A Bolt performance run measured the pages.

## Context

An owner reads the past conversations, the rhythm, the brief wait, the
diary and the spend on a page or through `lg`. The view answers them
beside the loop from the runtime database (ADR 0038). Each read opened a
new connection to `lg.db`, ran one or two statements and closed it.

SQLite parses the schema of a file at the first statement of each
connection. The engine has many tables and indexes, so that parse took
about 4.4M instructions. Callgrind counted it as 45% of a history page,
48% of a rhythm page and 67% of a diary page after 200 messages. The new
connection also read the pages of the file from the disk cache again.

The state reads and the commit count keep a connection already
(`runtime_state::StateReader` and `Commits`).

## Decision

The daemon keeps one connection for the reads of the owner
(`littleguy_stores::runtime_reads::RuntimeReads`).

- **A read takes the connection and gives it back.** No lock is held
  during a read. A read that finds the connection taken opens its own, so
  a long listing makes no other read wait. One connection stays at most.
- **A read that fails closes its connection.** The next one opens again.
- **It is the same connection as before.** It cannot write, twice: the
  read-only flag and `query_only`. It holds no transaction between reads,
  so it never blocks the writer or a checkpoint.
- **It keeps its statements.** The reads use `prepare_cached`, so a read
  compiles none after the first. SQLite compiles a statement again itself
  after a change of the schema.
- **It closes before the runtime.** `impl Drop for Daemon` closes the
  reads for good, as it closes the state reader. A page in flight still
  answers over its own connection, and none stays.
- **A path still works.** `RuntimeFile` is a path or the kept reads. The
  `run_log` and `model_usage` tools keep their path: the runtime holds the
  tools, so nothing closes a connection of theirs before it.

The state reader stays apart. It holds its lock during a read, and a long
listing must not hold up the state of a page.

## Consequences

- The measurements are in [`docs/profiling.md`](../profiling.md).
- The daemon holds one more read-only connection after the first of these
  reads, with its schema, its statements and a page cache of at most 2 MB.
- The property test `a_kept_connection_reads_what_a_new_one_reads` holds
  the kept connection to a new one after turns, clears, purges,
  checkpoints and schema changes. The test
  `a_stopped_daemon_leaves_no_wal_after_the_reads_of_the_owner` checks
  that the runtime closes last.
