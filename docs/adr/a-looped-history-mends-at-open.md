# ADR: A looped history mends at open

## Status

Superseded, 2026-12-27. AletheiaDB 0.6.0 breaks each loop when it reads the
history (AletheiaDB#4244), so `loops::mend` is gone. The engine makes no
`versions.idx.looped`: it warns, and the next save writes the mended history.
The tests that open a looped memory stay. Before that: accepted, 2026-12-27.
Roadmap entry
[a-stuck-start-says-so](../roadmap/a-stuck-start-says-so.md). It adds one
exception to [a memory that does not open](a-memory-that-does-not-open.md),
which leaves the directory as it is.

## Context

An agent of a fleet answered "lg is starting" for hours. Each start
stopped after the line "Index restoration completed successfully" of
AletheiaDB, with no error. A new start and a new lg gave the same.

AletheiaDB keeps the versions of a node as a chain. After it loads the
version history, it counts from the newest version back to the last full
copy. That count (`count_since_anchor`) has no limit. A version that names
itself as the version before it makes the count run for good. A test with
AletheiaDB 0.5.0 gives the same last line and the same hang.

A release before 0.5.0 could write such a version. After a crash its replay
could give one version id two times. The second write then took the version
for the head of its own chain. The next save put the loop in the file.

The hang gives no error. So the rule that a memory that does not open goes
off never ran.

## Decision

- **lg breaks each loop before the engine reads the file.** `loops::mend`
  runs before each open that a daemon does: beside `lg.db`, on the memory
  fleet, and before a move to new embeddings.
- **Only a loop changes the file.** A sound history stays byte for byte.
  A history that does not read stays too, and the open says why.
- **The oldest version of a loop loses its wrong link.** It goes behind the
  version that names it as the next one. With no such version, it starts
  its chain, as a full copy of what it holds.
- **The live version becomes a full copy** of the node in the graph file. So
  what the memory knows now stays exact.
- **The file as it was stays** beside the mended one, as
  `versions.idx.looped`. A WARN gives the number of loops.
- **A loop that does not save fails the open.** The memory goes off, with
  the reason.

## Consequences

- A looped memory opens again with its current facts.
- The change that a looped version held is gone since the second write. A
  recall as of a past time can miss it.
- Each start reads the history file one more time. The file is small beside
  the rest of the open.
- A memory that comes back from its replica has no directory before the
  open. The open then meets the limit of
  [a stuck start says so](a-stuck-start-says-so.md), and the next start
  mends the directory.
- The engine needs the same limit. When a release has it, this module can
  go.
