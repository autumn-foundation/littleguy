# ADR: Unlinked memories

## Status

Accepted, 2026-12-18. The fifth engine of
[ADR: explore through a copy](explore-through-a-copy.md), after
`themes`, `audit`, `related` and `drift`. Roadmap entry
[unlinked-memories](../roadmap/unlinked-memories.md).

## Context

Wormhole of AletheiaDB takes a list of nodes. For each, it finds the `k`
nearest nodes in the default vector index, and keeps those that no path
of at most `max_hops` outgoing edges reaches. It sets no floor on
closeness.

On the store, the nearest nodes of a memory are its ended versions and
nodes of other kinds, and the paths run through `REPLACES` chains and
entity hubs. Notes, ideas and goals never get entity edges, so every
close pair of them would count as unlinked by construction. A fact with
no triple names no entity, so it would too.

`related` answers which entities share neighbours but no fact. It
carries no vectors, and leaves closeness in meaning to this view.

## Decision

### 1. The view

`explore` gets an `unlinked` view (`AletheiaStores::unlinked`): pairs of
memories that are close in meaning but that nothing ties together. It
takes a `threshold` of closeness from 0.5 to 0.99 (0.75 by default), a
`pool` of 10 to 500 memories (200 by default) and a `limit`.

### 2. The pool

- The newest current facts and episodes of the scopes of the caller,
  each with a finite vector of the size of the store that is not zero.
- Each must name at least one clean entity: a fact through `SUBJECT` and
  `OBJECT` with no edge of outside text, an episode through `MENTIONS`.
  A fact with an edge of outside text ties nothing, as `recall` does
  not follow it. These count as `untied` and stay out. Notes and the
  other kinds stay out, since they never name an entity.

### 3. What ties two memories

Two memories are linked when one of these holds:

- they name one entity, one `SAME_AS` group as one;
- they come from one run (a `FROM` edge to one episode);
- one is the run of the other.

Each tie is a middle node of the copy, with an edge each way, so the
search of Wormhole runs both ways. A run in the pool ties its facts with
no middle node. `NEXT` is not copied, so two runs in a row are not
linked.

- A tie of fewer than two memories of the pool ties nothing, so it stays
  out. The copy stays small.
- An entity that ties more than 64 memories of the pool is a hub
  (`littleguy_core::explore::hub`). It would tie almost everything, so it
  stays out too, and the answer names it. The degree counts the pool
  only, from edges already read. A run is never a hub: the facts of one
  call stay tied, however many there are.

### 4. The copy

The copy holds the pool with its vectors and the ties, with a cosine
vector index on the embedding (`projection::build_with`). The index
comes before the first row, so the graph of the index is the same on
each call. Wormhole runs with the 24 nearest memories and two hops:
memories of one run are each other's nearest, so a smaller number would
hide the unlinked ones behind them.

### 5. The answer

- Wormhole finds a pair from each end. The view keeps it once, with its
  best score, at or above the threshold.
- A pair of facts at 0.92 or more is the question of `duplicates`. The
  view counts it in `duplicates` and does not show it.
- Each end passes `keep` with `Window::Now`, so an ended version or
  another scope never shows. The closest pair comes first, then the
  newest.
- The view suggests no edit. Only the owner joins two names with
  `SAME_AS`, and a link made up from closeness would be a false memory.

### 6. A feature

`unlinked` needs `explore-copy` and `entity-graph`, as `related` does.
It adds no plugin feature: `explore` already compiles Wormhole.

## Consequences

- The assistant can find memories that the entity graph failed to tie
  together: one thing named twice, or a fact that would join them.
- A call reads every current fact and episode of the scopes once, and
  builds a copy of at most 500 memories and their ties with an index.
- An unkeyed fact and the other kinds never show. The answer counts the
  untied memories, so this is never silent.

## Alternatives

| Option | Verdict |
|---|---|
| Wormhole on the store | Rejected. Ended versions and other kinds crowd the nearest, and the paths run through versions and hubs. |
| The hub cap of `related` | Rejected. It counts the neighbours of an entity in the whole store, ended facts included. The pool degree is what bounds the paths, and it costs no read. |
| Notes, ideas and goals in the pool | Rejected. They name no entity, so each close pair would be unlinked by construction. |
| A suggested edit | Rejected. Closeness does not say which fact is missing. |
| `trail` with Ariadne | Deferred. On this graph only `FROM` points forward in time, so a trail is mostly a chain of later nearest memories, close to `connect` and `drift`. |
