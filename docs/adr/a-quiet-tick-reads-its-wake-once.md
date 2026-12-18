# ADR: A quiet tick reads its wake once

## Status

Accepted, 2026-12-18. A Bolt performance run measured the idle second.

## Context

`lg serve` ticks once a second, and most of a day is idle seconds. ADR
`a-quiet-tick-replays-nothing` made a quiet tick reuse the wait of its
last drive and the runs of its last list. Each idle second still read the
wake of the runtime (`SqliteRuntime::next_wake_since`) three times:

- the idle check (`Daemon::poll_plan`) asks whether a wake is due now;
- the quiet drive check (`Daemon::idle_drive`) asks whether a wake fell
  due since the kept drive started;
- the view that the loop publishes after each tick shows the next wake
  (`Daemon::next_wake_ms`).

The wake read is one SQL statement over the running runs, their timers
and tasks, the schedules, the throttles and the batch jobs. Callgrind on
`cargo xtask profile daemon --messages 1 --idle 60` against `--idle 0`
counted 569K instructions for each idle second, and the three reads were
200K of it (35%). Within the tick alone, the two reads were 68%.

## Decision

With no commit, the database is the same. The read takes the time of the
read for two things: a backoff counts only after the start of the last
drive, and a throttle uses the rate in effect now. A later read only
drops a backoff that ended, and a throttle rate changes only at the end
of an override, which is itself a wake. So a later read never gives an
earlier wake, and a wake that has not fallen due stays the wake. The
other inputs of the read are fixed for the life of the runtime here:
littleguy sets no cost hold, no pause ceiling and no scheduler switch.

So each wake read is kept with the commit count before it and the time
after it (`KeptWake` in `daemon.rs`):

- The check and the view share one kept read of the wake now. The quiet
  drive keeps its read of the wake since its drive in the kept wait, so a
  new drive drops it.
- A read answers with the kept wake only when both counts are known and
  equal, the clock has not gone back past the kept read, and the kept
  wake is after now (`littleguy-core::quiet::rereads`). So a kept answer
  is never a due wake. At the kept wake, the tick reads again.
- The count is read before the wake. A commit between the two moves the
  count, so the next read reads again.
- The commit counter (`runtime_state::Commits`) holds its connection
  behind a lock, so the view, which has a shared borrow of the daemon,
  can count too.
- A reload can move a schedule, so it drops the kept wake.

`formal/verus/src/quiet.rs` proves `rereads`: a commit, a failed count, a
clock that went back or a kept wake that fell due always leads to a new
read, and nothing else does.

## Consequences

- An idle second costs 376K instructions, down from 569K (-33.9%). The
  mean tick costs 73K, down from 203K (-63.8%). The wake read costs 26K
  per tick, down from 222K (-88.2%). The work of a message does not
  change.
- Each view reads `data_version` once more, about 10K instructions.
- A writer that moves a wake without a commit to the runtime database
  would go unseen until the kept wake falls due. A setting of the engine
  in memory is such a writer: a cost hold, a pause ceiling or the
  scheduler switch. littleguy sets none of them. One that does must drop
  the kept wake.
- An engine upgrade that adds a wake source that comes earlier as time
  passes breaks the rule. The test `a_quiet_tick_reads_the_wake_once`
  compares the kept wake with a fresh read.
