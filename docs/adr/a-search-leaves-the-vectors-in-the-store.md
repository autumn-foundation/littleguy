# ADR: A search leaves the vectors in the store

## Status

Accepted, 2026-12-31. A Bolt performance run measured the searches of the
memory. It amends [ADR 0047](0047-memory-on-aletheiadb.md).

## Context

A recall reads many nodes. It asks the vector index for 48 of them to show 8,
because other scopes and old versions share the index. Before that, it brings
the mirror of the ideas, goals, skills and scripts level, and reads each node
of the mirror for it.

The plugin gives a node as JSON, with its embedding as one JSON number for
each dimension. The default embedder has 256 dimensions, and a hosted one
often 1,536. No search reads that vector: the index gave the score already.

`cargo xtask profile daemon --recalls 10` puts numbers on it, for an agent
with 30 skills. The JSON of the nodes was 39% of the instructions of a search
after 45 messages, and 37% after 300.

## Decision

`health::Db` reads the nodes of a search and of the mirror on the engine
itself, with `with_engine`, and leaves the embedding out (`graph::plain`).
The rest of each node, the order, the scores and the snapshot stay the same,
and a test compares them with the answer of the plugin.

The reads inside a transaction of the plugin still give the vector. Those that
matter read one node or a few.

## Alternatives

| Option | For | Against |
|---|---|---|
| **Read on the engine** | No change elsewhere, and each kind of search gains | Two short copies of a call of the plugin |
| Ask the index for fewer nodes | Fewer reads | A recall then asks twice more often, and the mirror still reads all |
| Skip the refresh of the mirror when nothing changed | Saves the read of the skills folder too | Needs a mark for each of four records, and an owner edits the skills by hand |
| An option of the plugin to leave the vectors out | One place, and transactions gain too | A release of autumn-plugin-aletheiadb first |

## Consequences

- One search costs a third less. Callgrind, default features, mean of ten:

  | Messages | Before | After |
  |---|---|---|
  | 45 | 3,595,679 | 2,351,309 (-34.6%) |
  | 300 | 3,746,955 | 2,489,618 (-33.6%) |

- The cost of a search no longer grows with the dimensions of the embedder
  through these reads.
- A search that needs the embedding of a hit must read the node itself.
