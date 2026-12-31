# ADR: A start leaves the disk to itself

## Status

Accepted, 2026-12-31. Roadmap entry
[a-start-leaves-the-disk-to-itself](../roadmap/a-start-leaves-the-disk-to-itself.md).

## Context

On 2026-12-31 a config change restarted `autumn-coder`. Its start took
213 s. It used about 2 s of processor time and waited for the disk for the
rest. Two steps took most of the time:

- **The open of the memory, 71 s.** For 63 s after the replay of the log, it
  logged nothing. A trace of the system calls of the same `lg` shows what
  runs there. Each open enables the 16 property indexes of the memory again.
  AletheiaDB 0.7 saves its whole list at each `enable`, also for an index that
  it has. Each save waits for the disk twice, so each start waited 32 times.
- **The open of the daemon, 51 s.** The step also started the ship of the
  runtime file. The first ship folds the WAL into the file and copies the
  whole file, 2.8 GB on this agent. The next reads of the start then share
  the disk with that copy.

The step "the start of the socket and the routes" follows the ship too. It
took 0.1 s to 164 s in the nine starts of this agent before.

## Decision

- **An open enables only the indexes that the engine does not have.** A
  directory of an older engine and one from a backup still get each index.
- **The runtime ships once `lg` listens.** `Daemon::with_after_start` holds
  the work until the daemon is ready, and runs it before the first job.
- **A ship that does not start still ends `lg`**, as before. No daemon runs on
  without its replica.
- **The read of the next wake is its own step.** So the log shows which part
  of the old step was slow.

## Alternatives

| Option | For | Against |
|---|---|---|
| Wait some minutes before the first ship | The first chat has the disk too | The replica is behind for that time |
| A lower disk priority for the copy | No order to keep | A test on a cloud machine showed no gain |
| Fix `enable` in AletheiaDB only | Helps each user of the engine | `lg` gets it only with a release |

## Consequences

A cloud machine with a cold cache, 150 reads a second, 250 ms added to each
wait for the disk, and a runtime file of 1 GB. Two starts each. The first
build is the edge release of that day, which also lacks the notes fix of
littleguy#834:

| | Before | After |
|---|---|---|
| The open of the memory | 13.4 s, 13.3 s | 2.3 s, 3.2 s |
| The whole start | 18.0 s, 17.5 s | 3.2 s, 7.8 s |

- The replica starts later by the last steps of the start. The daemon runs no
  turn in that time, so no turn waits longer for its ship.
- The copy still runs after the start. The first minutes can still be slow.
- The share of the copy in the 51 s is not measured on a Sprite. The new step
  measures it at the next start.
