# ADR: The memory writes its edges

## Status

Accepted, 2026-12-08. Roadmap entry
[memory-writes-its-edges](../roadmap/memory-writes-its-edges.md). It amends
[ADR 0047](0047-memory-on-aletheiadb.md) and
[ADR 0050](0050-more-than-memory-in-aletheiadb.md).

## Context

The Memory tab of zerg showed a live agent at 351 nodes and 0 edges
([ADR: the health of the memory store](memory-health.md)). Only one path
wrote an edge: `FROM`, from a `Finding` to a `Page`. A fact, an episode and
a mirror node were each a lone node. A replace kept the old fact only in
the `replaces` property. So `memory_node` always showed no edges.

AletheiaDB has two rules that shape the design. A retract of a node keeps
its edges, and they still count. A new edge to a retracted node fails the
whole transaction.

## Decision

- **The store writes an edge only for a link that it knows as it writes.**
  The write of a node writes its edges in the same transaction.

  | Label | From | To | Written when |
  |---|---|---|---|
  | `REPLACES` | a new version of a `Fact`, `Note`, `Idea`, `Goal`, `Skill` or `Script` | the version it replaces | the new version |
  | `FROM` | a `Fact` | the `Episode` of the run that wrote it | the later of the two |
  | `NEXT` | an `Episode` | the next `Episode` of its scope | the later episode |
  | `FROM` | a `Finding` | the `Page` it read | the finding (ADR 0050) |

- **`REPLACES` keeps the property.** The new node keeps `replaces` too, for
  the readers that use it.
- **`FROM` reads the run from the edit key.** The engine keys a memory edit
  of a tool call `<run>:<step>:<call>`. It gives the episode of the run the
  run id as its id. The engine writes the fact first and the episode at the
  end of the op. So the episode links each fact of its run, and a fact links
  an episode that is there already. A fact keeps its edit key in `key` and
  its run in `run`. `formal/verus/src/run_key.rs` proves that the kernel
  finds the run of each key of that shape, and of no other key.
- **`NEXT` points forward in time.** The current episodes of a scope make
  one chain in the order of their node ids. The request said "from an episode
  to the one before it". The label then reads backwards, so the edge goes
  from the earlier episode to the later one.
- **A retract ends the edges first.** A memory clear and an episode clear
  end the edges of each node that they retract. So the health counts only
  live edges, and no later write links a retracted node.
- **The backfill.** At the first open of an older directory, the store
  writes each `REPLACES` that a `replaces` property records, and the `NEXT`
  chain of each scope. It writes at most 10 000 edges per transaction, and
  skips an edge that exists. The `Meta` node then records `edges = 1`. A new
  directory records it at once.
- **`memory_health` and `memory_node` need no change.** They read the edge
  counters and the edges of AletheiaDB.

### What the store does not link

- **No `FROM` for an older fact.** A fact from before this change keeps no
  edit key. So the backfill cannot find its run.
- **No `FROM` for a fact of consolidation.** The pass mark names the
  episodes that the pass read, not the episode of each fact. An edge to each
  episode of the pass would claim links that can be false.
- **No `MIRRORS`.** A mirror node mirrors a row of `memory.db`. The row is
  not in the store, so the edge has no target.
- **No edge from `connect`.** A bridge is inferred, not known. `connect`
  stays read-only.

## Consequences

- zerg shows the edges in its Browse view with no change.
- Each op adds about one `NEXT` edge, and one `FROM` edge for each fact
  that a tool call wrote.
- An append reads the ids of the episodes of its scope to find the last
  one. It reads ids only, not nodes.
- A call id with `:` names no run, or a run with no episode. Its fact then
  gets no `FROM` edge, never a wrong one.
- The design reads the key format of autumn-harvest 0.11 for a tool call,
  and its episode id. An engine that changes them stops new `FROM` edges.
  Check both at each engine upgrade.
