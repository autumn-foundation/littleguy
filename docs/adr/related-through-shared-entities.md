# ADR: Related through shared entities

## Status

Accepted, 2026-12-18. The third engine of
[ADR: explore through a copy](explore-through-a-copy.md), after `themes`
and `audit`. Roadmap entry
[related-through-shared-entities](../roadmap/related-through-shared-entities.md).

## Context

The entity graph links a fact to the things it names: `SUBJECT` and
`OBJECT` go from a fact to an entity, `MENTIONS` from an episode, and
`SAME_AS` joins two names of one thing
([ADR: memory is an entity graph](memory-is-an-entity-graph.md)). Two
entities never link to each other directly.

Prophet of AletheiaDB predicts links. For one node it takes each node two
hops away that is not a neighbour, and scores it by the neighbours the
two share, each weighted by `1 / ln(degree)` (Adamic-Adar). Its score is
that sum times `1 + cos`, the cosine of the two vectors, or 0 with no
vector. It reads the two-hop neighbourhood of the node, with no label
filter.

On the store, the neighbours of an entity are the facts and episodes
that name it, of every edge kind and every version. So the nodes two
hops away are the entities that already share a fact: the opposite of
the question. The ended versions keep their edges, outside text counts,
and two names of one thing look like the best pair. Prophet needs a
graph of entities, with one kind of edge.

## Decision

### 1. The view

`explore` gets a `related` view. It takes an `entity` and a `limit`, and
lists the entities that share neighbours with it but no current fact,
the strongest first (`AletheiaStores::related`).

### 2. The copy

The view builds the entity graph that the current facts draw, and runs
Prophet on a copy of it.

- One node for each `SAME_AS` group: its smallest clean member. A group
  with no clean member does not show.
- One edge for each pair that a current clean fact of the facts scope
  names as subject and object. A fact with an edge of outside text draws
  no edge. A pair is one edge, however many facts name it, so a degree
  counts distinct neighbours.
- The objects of one list fact share it, but draw no edge between them:
  a list of sixteen would draw a clique of 120 edges.
- The copy holds the ego graph of the entity: the entity, the entities
  that share a fact with it, and theirs, with the edges of the first
  two. That is all that Prophet reads for one entity, so the score is the
  same as on the whole graph with the links of the hubs left out
  (section 3).
- The copy carries no vectors, so the score is Adamic-Adar alone, the
  same on each call. How close two memories are in meaning, with no tie
  between them, is the question of `unlinked` (Wormhole,
  [ADR: unlinked memories](unlinked-memories.md)).
- A copy holds at most 2 000 entities. Past it the call is refused
  whole, with a hint to ask about an entity with fewer facts. An entity
  that shares a fact with 2 000 others or more is refused before the
  read of its neighbours.

### 3. Hubs

A personal memory has hubs: the owner, a home, a project. A hub shares a
fact with almost every entity, so every pair of its neighbours would be
two hops apart, and the work grows with the square of its degree.

- An entity with more than 64 neighbours is a hub
  (`littleguy_core::explore::hub`). Adamic-Adar weighs a hub of degree
  `d` by `1 / ln(d)`, so past 64 it adds less than 0.25.
- The read of a neighbour or of a candidate stops at 65 neighbours, or at
  1 000 facts. Ended versions keep their edges, so an entity with a long
  history has many facts and few neighbours. One that reaches 1 000
  facts counts as a hub. The read of the edge list of an entity is the
  one cost that these caps do not bound.
- A neighbour of the entity that is a hub stays in the copy as a node,
  so the degrees of the others stay right. Its own neighbours are not
  copied, so a pair that shares only a hub is not related.
- A candidate that is a hub does not show.
- The answer names the neighbours of the entity that are hubs, at most
  five, and counts them. That count does not change with the limit.

### 4. The answer

- Each row gives the entity, its `strength` (the Prophet score), how many
  neighbours it `shared`, the shared neighbours `via` (the rarest first,
  at most three), and two `bridges`: a current fact from the entity to
  the first shared neighbour, and one from it to the row.
- `linked` counts the entities that share a current fact with the
  entity.
- A second read checks each candidate against the store as it is now. A
  candidate that a current fact links to the entity does not show, so a
  fact written while the copy ran counts. The check reads every fact of
  the entity, with no cap. A candidate merged into another group since
  does not show. A merge can give the entity a new representative, so
  the check compares each candidate with the representative now: an
  alias of the entity never shows. An entity that a clear took away
  gives no answer, and a bridge that ended since does not show.
- The kernel `littleguy_core::explore::related_shown` decides each row:
  another entity, not linked, and no hub. `formal/verus/src/explore.rs`
  proves that a shown entity is none of the three.
- Prophet returns ties in the order of a hash set. The view sorts by the
  score in thousandths (`littleguy_core::explore::thousandths`), then by
  the shared neighbours, then by id. So the order is the same on each
  call.
- An entity row passes no `keep`, since no recall kind holds an entity.
  Each row is a clean entity of the facts scope, and each bridge passes
  `keep` with `Window::Now`.

### 5. No suggestion

The view suggests no edit. Prophet gives no relation to write, and a
fact made up from a guess would be a false memory.

### 6. A feature

`related` needs `explore-copy` and `entity-graph`. `explore-copy` now
turns on the `semantic-reasoning` feature of the plugin. A build without
the entity graph offers no `related` view.

## Consequences

- The assistant can ask who or what is close to one entity in the
  memory, without a fact that says so, and see why.
- The view reads only the neighbourhood of one entity, not the whole
  history. A neighbour costs at most 65 neighbours or 1 000 facts to
  read, beside its edge list.
- The score leaves out the hubs, so two entities that share only the
  owner are not related. The answer names the hubs, so this is never
  silent.
- `with_copy` now takes the hint of its view, so a refusal says how to
  ask that view for less.

## Alternatives

| Option | Verdict |
|---|---|
| Prophet on the store | Rejected. Two hops through a fact reach the entities that already share it. |
| A view over the whole memory, every pair | Deferred. The work grows with the square of each degree. One entity answers the question that an owner asks. |
| Vectors on the copy | Rejected for now. A mean of fact vectors is a guess at the meaning of an entity, and it would make the score change with the embedder. `unlinked` asks about meaning. |
| Oracle (personal PageRank) | Rejected. It walks at random, so two calls give two answers, and it does not leave out the neighbours. |
| Our own Adamic-Adar, with no copy | Rejected. Prophet is the engine that the owner asked for, and the copy keeps its read small. |
