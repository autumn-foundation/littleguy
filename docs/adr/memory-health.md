# ADR: The health of the memory store

## Status

Accepted, 2026-12-06. Mark wanted to see how AletheiaDB holds up as the
memory of each agent in his zerg fleet, its largest real load so far. He
wanted a page for it, not only a shell. zerg takes the page in its ADR
`memory-health`. Amended by
[ADR: memory is an entity graph](memory-is-an-entity-graph.md): the health
also counts entities and relations.

## Context

The memory of an agent lives in AletheiaDB (ADR 0047). Nothing showed its
state. The only signs were three lines that AletheiaDB prints at each
start:

```text
Index restoration completed successfully: 1 nodes, 0 edges loaded
Temporal index restored: 5 node versions, 0 edge versions
✓ Loaded vector index 'embedding': 1536 dimensions, 0 vectors
```

These lines count only the indexes that the last clean close saved.
AletheiaDB saves them at a clean close, and a Sprite often stops `lg`
with no clean close. Each write after the save comes back from the
write-ahead log, with a line `Replaying N WAL entries`. So the start lines
can show a store that looks empty when it is not, and each start replays
a log that only grows.

AletheiaDB keeps cheap counters of its own: `AletheiaDB::stats` and the
statistics of its planner. Each one is an O(1) read.

## Decision

- **Three owner requests read the store**, and none writes. They go
  through the owner hook, so zerg can show them on a page.
  - `memory_health`: the counts of nodes, edges and vectors, the nodes of
    each label that littleguy writes, the versions of the history, the
    temporal vector index, the write-ahead log, the size of the directory
    and of each backup that a move to new embeddings left, the time of the
    open, and the calls since the open.
  - `memory_nodes`: the newest nodes of one label, at most 200.
  - `memory_node`: one node with its versions and its edges.
  A node never shows its embedding. Only the labels that littleguy writes
  browse.
- **Each call to AletheiaDB counts.** A thin wrapper of the client times
  each call by kind (`read`, `write`, `search`, `node`, `engine`) in a
  histogram of powers of two microseconds, and keeps the last error. The
  health reports the median, p95 and p99 of each kind. A reported bound is
  never below the true percentile, and at most twice it.
  `formal/verus/src/latency.rs` proves the percentile kernel.
- **`lg` samples the counts each hour** into `memory_samples` of the
  SQLite store, which keeps 30 days. The health carries the samples, so a
  page shows the growth with nothing kept in zerg. A paused Sprite runs no
  task, so a sample never wakes one.
- **lg does not save the indexes itself.** AletheiaDB saves them on its
  own thread every five to ten minutes, and a start replays the log after
  that save. A save from lg would also hold the memory write lock, and no
  upkeep may block a read or a write (ADR
  `embeddings-fill-in-the-background`).
- **The health carries the vector fill:** whether a pass runs, how many
  nodes waited and how many it filled, and why the last pass stopped.
- **`lg memory`** prints the health, and `--label` and `--node` browse.

## Consequences

- The owner sees the memory of each agent from zerg, with no shell.
- A health read takes the planner statistics again. It reads index
  lengths, never each node.
- The samples table is bounded, so it never needs an index.
- A search of the graph by meaning is the existing `recall` request (ADR
  0061). The health adds no second search.
