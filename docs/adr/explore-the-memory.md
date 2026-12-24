# ADR: Explore the memory

## Status

Accepted, 2026-12-16. Mark asked for more of the semantic reasoning,
search and other tools of AletheiaDB in littleguy. Roadmap entry
[explore-the-memory](../roadmap/explore-the-memory.md). It builds on
[ADR 0049](0049-connect-by-meaning.md), [ADR 0050](0050-more-than-memory-in-aletheiadb.md)
and [ADR: memory is an entity graph](memory-is-an-entity-graph.md).

Amended 2026-12-23 by
[ADR: changes between two times](changes-between-two-times.md): that
view shows ended versions, each as the memory held it at one of its two
times.

Amended 2026-12-18 by [ADR: drift of a topic](drift-of-a-topic.md): a
view may count ended facts inside a centre or a count, though never
show one as a row.

Amended 2026-12-17: the first text said that many owners share one
database. That is wrong. Since ADR `durability`, one `lg serve` serves
one owner, and each littleguy has its own database. The scopes of the
store are the kinds of one owner: facts, episodes, notes, plans, skills
and research. The reasons below now say what crowds an answer: ended
versions and other kinds.

Amended 2026-12-24 (issue #471): `typical` lists as an outlier only a
node that stands apart, and `about` finds a name typed without its
accents.

## Context

littleguy reads its memory in AletheiaDB with two tools. `recall` finds
the nodes nearest to one query. `connect` takes the centroid of several
seeds through Muse, and follows the entity graph between them. Muse is
the only engine of AletheiaDB that littleguy runs.

AletheiaDB 0.4.0, the version that `autumn-plugin-aletheiadb` 0.4.1
links, has about 60 engines in five cohorts, and more reads on the core.
A survey read the source of each one and asked four questions:

1. Does it only read? A memory write goes through the engine rules
   (ADR 0047), so an engine that writes a node or an edge does not fit.
2. Can its answer hold only what the call asks for? The database holds
   the memory of one owner (ADR `durability`), but it keeps every ended
   version as a node, beside the nodes of each other kind: episodes,
   notes, plans, skills, research and entities. An engine that returns
   the nearest nodes of the whole index fills its `k` places with them.
3. Does it say something on the graph of littleguy? The graph is sparse.
   A node never changes its embedding: a new version is a new node, and
   an older version gets `ended_ms` and stays in the store.
4. Is its cost bounded?

Most engines fail one question:

| Engines | Why not |
|---|---|
| Luna, Chimera, Alchemy, Cartographer, the merge of Highlander, Drift alarm | They write nodes or edges. |
| Fishing, Chameleon, Mosaic, ConceptAlgebra, Wormhole, the detector of Highlander, Ariadne, Dissonance, Polygraph, Tremor, Sybil, Wildfire, `list_changes`, AQL | They read the whole index or graph with a fixed `k` and no filter, so ended versions and nodes of other kinds fill the answer. |
| Prophet, Oracle, Synergy, Telepathy, Voyager, Serendipity, Spectre, Tapestry, the navigator, Gravity, Synapse | They need a dense graph of one edge kind, or a random walk with no seed. |
| Omen, Dreamer, Echo, Aura, Chronos, Kairos, Sherlock, Mnemosyne, the temporal diff and narrative, Fossil, Thermos, Ripple | They read the change of a property or an embedding over time. A node of littleguy never changes either. |
| Hindsight, Counterfactual, Belief revision, Contradiction genealogy | They simulate writes, or read retractions that littleguy does not make. |
| Trust propagation, derivation lineage | littleguy writes no lineage edges and no confidence. |
| Prism, Metaphor | They fit, but on this graph each is a cosine against a phrase or a greedy match. Neither answers a question that an owner asked. |

Five reads pass all four questions. Each answers a question that
`recall` and `connect` cannot:

| Read | Feature of the plugin | The question |
|---|---|---|
| Horizon | `semantic-search` | How far does what I know about X reach, and where does it turn into something else? |
| The hybrid query: a traversal, a filter, then a rank by meaning | core | What do I know about this entity, best first for this topic? |
| `find_similar_with_predicate`: a nearest-node search that filters inside the index | core | Which facts say the same thing twice? |
| Archetype | `semantic-characterization` | Which memories are the core of a topic, and which are the outliers? |
| The Kaplan-Meier half-life | `semantic-temporal` | How long does a fact last before I change it, and which current facts are old? |

The tool list has a budget (ADR `one-tool-per-family`), and each tool
past the core waits behind the catalog (ADR `tools-behind-a-catalog`).
The five reads only read, and each reads the memory, which can hold
outside text. So they are one family with one effect and one label.

## Decision

### 1. One tool, `explore`, with a `view`

- `explore` is `ReadOnly` with the `untrusted_input` label, as `recall`
  is. A tick may call it. It waits behind the catalog.
- Each call names one `view`. Each view searches what is current: an
  ended version is never an answer. Each answer row starts from a
  `recall` row, so the model reads one shape. Its score takes the name of
  what it measures, such as `closeness` or `purity`, and a view adds the
  fields of its own question, such as `role` or `survival`.
- Each call runs the refresh of the mirrors first, as `recall` does
  (ADR 0050). So notes, plans and skills are level with `memory.db`.

### 2. The views

- **`thread`** takes a `topic`, a `depth` of 1 to 6 (3 by default) and a
  `threshold` of 0.3 to 0.95 (0.5 by default).
  1. The topic finds its seed, the closest current node of any kind, as
     a `connect` seed does.
  2. Horizon walks the edges of the seed, both ways, up to `depth` hops.
     A neighbour as close to the seed as the threshold joins the inside
     and the walk goes on from it. A neighbour below it is the edge of
     the thread, and the walk stops there.
  3. The answer is the seed, `inside` in time order, and `edge` closest
     first, each at most `limit` rows (1 to 20, 10 by default).
  - The walk crosses the edges that the store writes: `REPLACES`,
    `FROM`, `NEXT`, `ENDS` and `CONTRADICTS`. An entity, a scope node and
    a bookkeeping node have no embedding, so the walk stops at each. So
    the walk follows the timeline of the conversation, not the entity
    graph, and outside text cannot plant a bridge: each node that the
    walk passes is close to the seed itself.
  - An ended version can carry the walk, as it carries a chain of
    versions. It is never in the answer.
- **`about`** takes an `entity`, an optional `topic` and a `limit` (1 to
  20, 10 by default). It needs the entity graph.
  1. The name finds its entity and its `SAME_AS` group in the facts
     scope (ADR `memory-is-an-entity-graph`). A name with no exact key finds
     the entity whose key differs only in accents, so `Sao Paulo` finds
     `São Paulo`. A clean entity goes before one that only outside text
     names. A name with no entity, or with two that fit and are not
     merged, answers `no_entity`. `related` and `connect` read names the
     same way. A merge takes exact names only.
  2. Each role reads the facts that name the group as subject
     (`SUBJECT`) or object (`OBJECT`), or the episodes that mention it
     (`MENTIONS`). With a topic, one hybrid query per role filters by
     scope and ranks by meaning inside the engine. A node that waits for
     its vector has nothing to rank by, so it shows only with no topic.
     With no topic, each role lists the edges of the group and reads
     their nodes newest first, at most 5 000 of them. The engine row
     guard fails a query past its cap, and never cuts it short, so the
     listing does not use it.
  3. Each row names its `role`: `subject`, `object` or `mentions`. A
     fact that is outside text says `"outside": true`. So does the row
     of such a fact in every other view (issue #507).
- **`duplicates`** takes an optional `topic`, a `threshold` of 0.8 to
  0.99 (0.92 by default) and a `limit` of pairs (1 to 20, 10 by
  default).
  1. The candidates are the 50 current facts nearest to the topic, or
     the 50 newest current facts with no topic.
  2. Each candidate asks `find_similar_with_predicate` for its 5 nearest
     current facts, or fewer when the scope holds fewer other facts. A
     search for more than there are would read the whole index. The predicate keeps a `Fact` of the facts scope with
     no `ended_ms` and leaves out the candidate. The filter runs inside
     the index, so an ended version or another kind never takes a place.
  3. A pair is kept when its score reaches the threshold. Each pair
     shows once, by node id. Two versions of one entry are never a pair:
     only one version is current.
  - The view changes nothing. The model edits the memory with the
    `memory` tool, under its rules.
- **`typical`** takes a `topic`, a `pool` of 4 to 50 nodes (20 by
  default) and a `limit` of 1 to 10 per side (3 by default).
  1. The pool is the current nodes of any kind nearest to the topic, as
     `recall` finds them.
  2. Archetype scores the purity of each: its closeness to the centroid
     of the pool, from 0 to 1.
  3. The answer is `core`, the purest, and `outliers`, the least pure of
     the nodes that stand apart. A node stands apart when its distance
     from the centroid, `1 - purity`, is at least twice the median
     distance of the pool and at least 0.01 past it. The ratio fits an
     embedder of any spread. The gap keeps near copies together.
  4. So an even pool has no outliers, and neither has a pool under 4
     nodes. No row is in both sides, and the core never holds a node that
     stands apart.
- **`stale`** takes a `limit` of 1 to 20 (10 by default).
  1. Each version of each fact of the facts scope is one observation. An
     ended version lived from its add time to its end. A current version
     is censored at its age. A fact of the move from `memory.db` has no
     add time and is left out.
  2. The Kaplan-Meier estimator of AletheiaDB gives the half-life: the
     age by which half of the versions changed or went. It needs 20
     observations, else the answer says `insufficient_data`.
  3. The answer lists the oldest current facts, each with its age in days
     and the chance that a version of that age still stands.
  - An end is a correction or a clean-up. The answer says "changed or
    dropped", not "wrong".

### 3. Each answer stays in the scopes of the caller

- Every node that an engine returns passes `keep`, the filter of
  `recall`, with `Window::Now`. It checks the kind, the scope of the kind
  and the end time. So no view shows another scope or an ended version.
- Where the engine can filter inside the search, it does:
  `find_similar_with_predicate` and the hybrid query. So a full answer
  needs no growing loop there. `about` still grows its ranked query when
  ended facts take places, to at most 4 096, as `recall` does.
- Horizon and Archetype take only nodes that `keep` passed, or seeds
  from them. Archetype gets only nodes with a finite vector, so its sort
  never meets a `NaN`.

### 4. A kernel and its proof

`littleguy_core::explore` holds the integer rules of the views, and
`formal/verus/src/explore.rs` proves them:

- `bound`: an asked value falls in its range, and no value means the
  default.
- `far`: which nodes of `typical` stand apart. The median node never does.
- `split`: the core and the outliers of `typical` never share a row, and
  each holds at most `limit`.
- `pair_key` and `kept`: a pair of `duplicates` shows once, never a node
  with itself, and only at or above the threshold.

The scores reach the kernel in thousandths, so the proof needs no float.

### 5. A feature

`explore` holds the tool, on by default (ADR 0026). It needs `aletheia`
and turns on the `semantic-search` and `semantic-characterization`
cohorts of the plugin. The second turns on `semantic-temporal`. The
`about` view needs `entity-graph` too, and a build without it does not
offer the view. With `backend = "sqlite"` the tool is not offered.

## Consequences

- The assistant can ask four new kinds of question of its memory: the
  reach of a topic, the facts of a thing, the facts said twice, and the
  shape of a topic. It can also see how long its facts last.
- The build compiles three more cohorts of AletheiaDB. They are code,
  not services, and add no crate.
- A call costs at most one embedding call. `duplicates` runs at most 50
  filtered searches. `stale` reads each fact node of the scope once.
- The tool list sent on each model call does not grow: `explore` waits
  behind the catalog.
- The other engines stay off. A later ADR can add one when the graph
  gets what it needs: lineage edges for trust propagation, or a property
  that changes in place for the temporal cohort.

## Planning

### Brainstorm

1. One tool per engine.
2. Views of `connect` or `recall`.
3. One `explore` tool with a view per read. (Chosen.)
4. Run each engine on the whole index and filter after.
5. Copy the math of Archetype and the half-life into littleguy.
6. A background pass that writes the duplicates as ideas.

Idea 1 breaks the tool budget. Idea 2 makes two tools with many
arguments that the model must learn apart. Idea 4 fills the answer of a
small pool with ended versions and other kinds. Idea 5 drops the engine the owner asked
for, for 60 lines. Idea 6 writes, and the owner did not ask for a write.

### Reverse brainstorm

| Risk | Counter |
|---|---|
| An engine returns a node of another scope. | Each node passes `keep`. A test writes two scopes and asks each view. |
| An ended version shows. | `keep` with `Window::Now`. A test replaces a fact and asks each view. An edit can end a node while a view runs, so each view checks its rows again after the engine read. |
| `duplicates` pairs a fact with its own older version. | The predicate keeps only current facts. A test checks it. |
| A pair shows twice, as (a, b) and (b, a). | `pair_key` and `kept`, proved. |
| A row is both core and outlier. | `split`, proved. |
| Horizon walks the whole store. | `depth` at most 6, the threshold at least 0.3, and the engine cap. Past the cap Horizon fails, so the answer asks for a smaller depth or a higher threshold. |
| A `NaN` in a vector panics Archetype. | Only finite vectors reach it. The plugin turns a panic into an error. |
| A re-embed leaves two sizes of vector, and Horizon fails. | The move runs at open, before the store serves, and strips each vector of the old size. So a view never meets two sizes. |
| A hub entity has thousands of facts. | With no topic, the listing reads at most 5 000 nodes per role, newest first, and says that more may wait. With a topic, the rank keeps at most 4 096 rows and the query has a time limit. |
| Outside text bridges a thread. | The walk passes only nodes close to the seed, on edges the store writes. |
| The half-life of a young memory is noise. | Below 20 observations the answer says `insufficient_data`. |
