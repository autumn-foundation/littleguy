# ADR: A quiet tick replays nothing

## Status

Accepted, 2026-12-13. A Bolt performance run measured the idle tick.

## Context

`lg serve` ticks once a second. When only the assistant runs and no wake
is due, the tick drives the run of the assistant until it blocks
(`Daemon::poll_plan`, then `drive_run`). Between messages that run waits
on its next op. A drive of a waiting run still replays its whole history:
it loads every event, decodes the state snapshot, and runs the agent
workflow up to the same wait. The wait comes back unchanged.

Callgrind on `cargo xtask profile daemon --messages 45 --idle 60` counts
5.84M instructions for each idle second, and the drive is 92% of a tick.
An owner who sends 45 messages in a day leaves the daemon idle for most
of the 86,400 ticks of that day, so the idle drive is most of the work
that the daemon does.

The engine has no short cut for a run with no new input. The fix belongs
in autumn-harvest. Until then, littleguy works around it here.

## Decision

The outcome of a drive follows from the database, the clock and the code
that the runtime registered. So the idle tick keeps the outcome of a
drive, and the next idle tick reuses it, under these rules:

- The tick reads the commit count of the runtime database, the SQLite
  `data_version`, over a read-only connection of its own
  (`runtime_state::Commits`). That is `lg.db`, or the file of a durable
  runtime apart from the home (ADR 0048), never an old home file. A commit of any other connection, the
  runtime's included, changes it.
- The tick keeps an outcome only when it is a wait on a signal or on a
  timer, and the count is the same before and after the drive. A drive
  that committed, or that ran beside a commit, is not kept.
- The tick reuses a kept outcome only when the run is the same, the count
  has not moved, and no wake fell due since the kept drive started
  (`next_wake_since`). A due wake covers timers, retries, deadlines, a
  backoff that ended, and schedule slots.
- A reload registers new code, so it drops the kept outcome. A start
  keeps nothing. A count that fails leads to a drive.

`littleguy-core::quiet` holds the two rules, and `formal/verus/src/quiet.rs`
proves them: a commit, a due wake, another run or an outcome that is not a
wait always leads to a drive.

### The idle check lists the runs once (2026-12-15)

The idle check (`Daemon::poll_plan`) lists the running runs to see
whether only the assistant runs. Callgrind on the same workload counted
0.62M instructions for each idle second after the rule above, and that
list was 0.18M of it (29%). Only a commit starts or ends a run. So:

- The check reads the commit count first, then lists, and keeps the list
  with that count. A commit after the read moves the count, so the next
  check lists again.
- The next check reuses the kept list only when both counts are known
  and equal (`littleguy-core::quiet::relists`, proved in
  `formal/verus/src/quiet.rs`). A count that fails leads to a list.
- The wakes depend on the clock, so the check reads them each tick.
  ADR `a-quiet-tick-reads-its-wake-once` keeps that read too.
- A reload can name another assistant, so it drops the kept list.

## Consequences

- An idle second costs 0.74M instructions, down from 5.84M (-87.4%), at
  45 messages. The work of a message does not change.
- Each idle tick reads `data_version` twice and the wakes once more. Each
  drive reads `data_version` twice.
- A quiet idle tick lists no runs. The mean tick costs 0.55M
  instructions, down from 0.68M (-19.0%), at 45 messages and 60 idle
  seconds.
- A writer that changes what a waiting run would do without a commit to
  `lg.db` would go unseen. Only the registered code is such a writer
  today, and a reload drops the kept outcome.
- When autumn-harvest learns to skip a replay with no new input, this
  work-around can go.
