# ADR 0049: Connect by meaning

## Status

Accepted, 2026-12-01. Amended by
[ADR: memory is an entity graph](memory-is-an-entity-graph.md): `connect` also
finds paths of facts between the topics.

## Context

ADR 0047 put the memory and the episodes in AletheiaDB, with an embedding
on each fact and episode. The `recall` tool finds the nodes nearest to one
query. It cannot answer a question about two things at once: what links
the trip to Lisbon and the dentist? Two recalls give two lists, and the
model must find the overlap itself.

`autumn-plugin-aletheiadb` 0.3.0 makes each semantic cohort of AletheiaDB
an optional cargo feature, and it re-exports the `aletheiadb` crate. So
littleguy can run an engine of a cohort in `AletheiaDb::with_engine`, with
the types of the linked engine and no direct dependency.

The `semantic-reasoning` cohort holds eleven engines. Most of them need a
dense graph, or they write:

| Engine | Does | Fits littleguy? |
|---|---|---|
| Muse | Lists the nodes nearest to the centroid of a set of nodes, with a coherence and a novelty score | Yes. It only reads, and it needs only embeddings |
| Luna, Chimera, Alchemy | Write a new node, or new edges, from a set of nodes | No. A memory write goes through the engine rules (ADR 0047) |
| Prophet, Oracle | Predict links, rank by random walks | Not yet. The memory graph has one edge kind, `replaces` (amended 2026-12-08: it now has `REPLACES`, `FROM` and `NEXT`, [ADR: the memory writes its edges](memory-writes-its-edges.md)) |
| Omen, Dreamer | Extrapolate the drift of an embedding over time | Not yet. A fact never changes its embedding |
| Hindsight | A what-if overlay on the graph | Not yet. No tool asks a what-if question |
| Metaphor, Synergy | Align two subgraphs, score a group | Not yet. Both need structure |

## Decision

- **A `connect` tool.** It takes 2 to 6 topics and a limit of 1 to 20
  bridges, 5 by default.
  1. The store embeds the topics in one call.
  2. Each topic takes its closest current fact or episode of the
     assistant's scopes as its seed. It reuses the search of `recall`,
     with the same scope and time filter.
  3. Muse takes the distinct seeds and lists the nodes nearest to their
     centroid.
  4. The store keeps the current facts and episodes of the same scopes,
     leaves out the seeds, and returns the first ones as bridges.
- **The answer** has each seed (or `null` for a topic with no match), the
  bridges as `recall` rows, and two scores.
  - `coherence` is the score of Muse: the mean similarity of the centroid
    to each seed.
  - `novelty` is 1 minus the score of the closest kept node, seeds
    included. The novelty of Muse reads the whole index, other scopes and
    ended facts too, so the store computes its own.
- **Read only, current only.** The tool is `ReadOnly`, so a tick may call
  it. It carries `untrusted_input`, as `recall` does. It has no `as_of`:
  a seed and a bridge are what the memory holds now.
- **A search that grows.** Muse asks the index for a number of nodes. When
  the filter leaves too few bridges and the index had more, the store asks
  again for twice as many, up to 4 096, as `recall` does.
- **A feature.** `semantic-reasoning` holds the tool, on by default (ADR
  0026). It needs `aletheia` and turns on the cohort of the same name in
  the plugin. With `backend = "sqlite"` the tool is not offered.

## Consequences

- The model can ask what joins two threads of its memory in one call. The
  novelty score tells it when nothing does, which is a good moment to file
  an idea or ask the owner.
- The build gains the reasoning cohort of AletheiaDB. It is code, not a
  service, and it adds no crate.
- A connect costs one embedding call for all its topics, one search per
  topic and one Muse search.
- The other engines of the cohort stay off the tool list. A later ADR can
  add one when the graph gets the edges that it needs. ADR 0050 lays out
  what else the graph can hold.
