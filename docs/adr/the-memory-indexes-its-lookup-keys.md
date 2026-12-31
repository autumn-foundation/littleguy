# ADR: The memory indexes its lookup keys

## Status

Accepted, 2026-12-27. Roadmap entry
[the-memory-indexes-its-lookup-keys](../roadmap/the-memory-indexes-its-lookup-keys.md).

## Context

AletheiaDB finds a node by a property with a scan of each node of the
label, unless a property index holds the pair. Only the entity graph had
indexes. Each edit looked up its key, its entry and its run with a scan,
and each episode did the same. An ended fact keeps its node, so these
labels only grow.

The background fill looks every 5 minutes for a node with no vector. It
read every node as JSON, with its vector, and held them all at the same
time. Most often no node waits.

## Decision

- **Each lookup by a key has a property index.** `lookup::INDEXED` lists
  the 16 pairs. Each open enables those that are missing, because a
  directory of an older engine and one from a backup have none.
- **A lookup with no index fails in a debug build.** `Reads::find` checks
  the pair, so a test that runs a new lookup finds the gap.
- **`scope` and `kind` have no index**, except for episodes and entities.
  Most nodes of a label share the value, so the lookup reads most of the
  label with an index too.
- **The fill streams.** `execute_query` of the engine gives the nodes one
  by one, on several cores for a large label. The fill copies only the
  nodes that wait.
- **littleguy uses that stream as its cursor.** It is owned, so it can stay
  open between two calls. It is not a fixed snapshot, and a query has a
  time limit of at most 5 minutes.

## Alternatives

| Option | For | Against |
|---|---|---|
| An ordered index for "newest first" | Browse reads only what it shows | One entry more for each node, and Browse already holds ids only |
| Wait for resumable pages in the Rust API | A cursor that survives a restart | Needs a release, and the memory has no such reader |

## Consequences

A release build with 10 000 ended facts, 10 000 episodes and vectors of
256 numbers. Median of 60 writes, middle one of three runs:

| | Before | After |
|---|---|---|
| One edit | 2.9 ms | 1.1 ms |
| One episode | 4.2 ms | 1.0 ms |
| A fill with nothing to do | 211 ms | 17 ms |
| Peak memory that this fill adds | 35 MB | 0 MB |
| Open | 357 ms | 366 ms |

- The indexes live in memory. An open builds them from the nodes.
- A new lookup by a key needs a line in `lookup::INDEXED`.
