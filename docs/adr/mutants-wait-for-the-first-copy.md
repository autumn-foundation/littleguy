# ADR: Mutants wait for the first copy

## Status

Accepted, 2026-12-28. Superseded the same day by
[ADR: Mutants run in shards](mutants-run-in-shards.md): the gate no longer
uses the disk of the agent, so its runner waits for no copy.

## Context

Each start of `lg serve` ships a copy of the whole runtime file, because
the replicator forgets its generation when the process ends (ADR
`the-runtime-ships-a-daily-snapshot`). A start also puts back the mutant
run that the stop cut, and that run builds two trees from nothing.

On 2026-12-27 `autumn-coder` started for an upgrade at 23:11 UTC. It had
queued a mutant run 35 minutes before.

- The copy of 2.8 GB took 52 minutes. After earlier starts it took 5 to 6
  minutes.
- The tick that went on with the work of the agent took 53 minutes. Its
  model calls took 3 to 5 seconds each, with up to a minute between two
  steps, and one gap of 15 minutes.
- Statements stayed slow after the copy ended, so the copy was not alone
  on the disk.

No log line names the start of a mutant run, so that it ran beside the copy
is inferred from the queue and from the slow statements.

## Decision

The mutant runner waits for the first copy of the runtime file before its
first run. It waits 30 minutes at most, because a replica that is down never
gets the copy. A host with no `[durability]` waits for nothing.

## Alternatives

- **Go on with the generation of the last process.** Then a start copies
  nothing. The state of a generation is private to autumn-web, so the fix
  belongs there. It would make this wait short, not wrong.
- **Hold the agent too.** The owner would wait for a copy before an answer.

## Consequences

- After a start, a branch that waits for the mutant gate waits some minutes
  more.
- The daily copy of a process that runs on can still meet a mutant run.
