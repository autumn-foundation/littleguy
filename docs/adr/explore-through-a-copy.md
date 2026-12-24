# ADR: Explore through a copy

## Status

Accepted, 2026-12-17. Mark asked for the engines of AletheiaDB that
[ADR: explore the memory](explore-the-memory.md) left out. Roadmap entry
[explore-through-a-copy](../roadmap/explore-through-a-copy.md).

Amended 2026-12-18 by [ADR: drift of a topic](drift-of-a-topic.md): a
view may count ended facts inside a centre or a count, though never
show one as a row. §1, §3 and the reverse brainstorm hold that rule.

Amended 2026-12-23 by
[ADR: changes between two times](changes-between-two-times.md):
`changes` runs on the store and through no engine.

Amended 2026-12-17: the first text said that many owners share one
database, and that a copy keeps an engine from reading other owners.
That is wrong. Each littleguy has its own database: one `lg serve`
serves one owner (ADR `durability`). The copy stays, for the reasons
that the context now gives.

## Context

`explore` runs five reads of AletheiaDB that answer with current nodes
only. The ADR before this one left out about 50 engines. Many of them
read every node of the database, or the whole vector index with a fixed
`k`, and take no node list. The database holds one owner, but it keeps
every ended version as a node, beside the nodes of each kind and the
entities. So such an engine reads the whole history of the memory:

- Ended versions and other kinds crowd its answer. `themes` would group
  old wordings of a fact that the owner replaced.
- Its cost grows with the whole history, not with the question.

The engines are already in AletheiaDB 0.4.0, the version that
`autumn-plugin-aletheiadb` 0.5.0 links. No newer version changes them.
So the work is to give an engine only the nodes that the call asks for:
the current nodes, a pool near a topic, or the newest of them.

A survey read each engine left out and asked what it would take. Two
groups came out of it:

- About ten engines answer a question that an owner asks, once they
  see only the nodes of the call: Cartographer, Polygraph, Prophet,
  Ariadne, Wormhole, Aura, Thermos, Kairos, the drift math, and the
  temporal diff with Narrative.
- The rest do not answer such a question on this graph, or do not
  compile in 0.4.0. Luna, Chimera, Alchemy, the merge and the detector
  of Highlander, Fishing, Sybil, Synergy and Voyager are among them.
  Mosaic and Wildfire are not compiled. Each was left out for its value
  or its function, not because it writes.

An engine that writes is no problem in itself. The assistant writes its
memory already, through the `memory` tool and the engine rules
(ADR 0047). A write from outside text waits for the owner or carries a
tag, by the policy of [ADR: outside text is held apart](outside-text-is-held-apart.md).

AletheiaDB can open a second database in the same process.
`AletheiaDB::with_full_config` takes the folder of its write-ahead log.
A trial measured a copy:

- 50 000 nodes with no vector index take about half a second.
- 10 000 nodes with an HNSW index take 3 to 9 seconds.
- One commit holds at most about 1 024 entries of the log.
- Valid time can be set on a write. Transaction time cannot.

## Decision

### 1. A copy

An engine that reads the whole database and takes no node list runs
on a copy: a throwaway AletheiaDB that holds only the nodes of one call
(`littleguy_stores::aletheia::projection`).

- The view picks the rows: the current nodes of the scopes of the
  caller, or fewer. A row carries only the properties that the engine
  reads. So a copy for k-means holds a label and a vector, and no text.
- A copy holds at most the cap of its view. Past the cap the call is
  refused whole, with a hint to ask with a topic or a smaller pool. It
  is never cut short in silence (`littleguy_core::projection::admit`).
- It writes in chunks of at most 1 000 writes, and checks a 60 second
  deadline between chunks (`littleguy_core::projection::chunks`).
- One copy is built at a time in the process, behind a semaphore. The
  permit moves into the blocking task, so a cancelled call cannot let a
  second copy start while the first still runs.
- Its log lives in `<store>.copies/<pid>-<n>`, beside the store, and goes
  away when the copy drops. The open of the store sweeps that folder, so
  a killed daemon leaves nothing behind. A store in memory puts the log
  in a temporary folder.
- The ids of a copy start again at 1. `Copy::real` maps each one back,
  and no answer shows an id of the copy. Each answer row passes `keep`
  with `Window::Now` against the store, as every `explore` row does. A
  node that ended while the copy ran is not in the answer.
- A panic of an engine on the copy is a `Tool` error. The next call
  builds a new copy.

### 2. `themes`

The first view on a copy is `themes`: the main themes of the memory,
through `Cartographer::analyze`.

- It takes an optional `topic`, a `count` of 2 to 8 themes (4 by
  default), a `pool` of 10 to 2 000 nodes (300 by default), and a
  `limit` of 1 to 10 members per theme (3 by default).
- With no topic, the pool is the newest current nodes of each kind in
  the scopes of the caller, read by the scope index of the store. The
  answer gives `total`, the count of all such nodes, and `sampled` when
  the pool held fewer.
- With a topic, the pool is the current nodes nearest to it, as
  `recall` finds them. The answer gives no `total`.
- Only finite vectors of the size of the store reach the copy. k-means
  sizes its sums by the first vector, so a longer one would panic.
- Each theme lists its members closest to its centre first, by
  `closeness`, with its `size` and the members past the limit. The
  largest theme comes first. An empty theme is left out.
- k-means reads the pool up to 100 times per theme. The cap of the pool
  bounds the cost of a call.

### 3. The views that come next

Each is its own PR, on the same copy, unless the engine needs none.
`audit` runs on the store: Polygraph has no `k`, so no node crowds its
answer, and a copy would hold the same nodes
([ADR: audit the ends](audit-the-ends.md)).

| View | Engine | The question |
|---|---|---|
| `audit` | Polygraph | Which ends, replaces and disputes join two entries that share little meaning? |
| `related` | Prophet | Which entities share neighbours, but no fact? It runs on a copy of the entity graph, not of the nodes ([ADR: related through shared entities](related-through-shared-entities.md)). |
| `drift` | Aura, Thermos, Kairos, the drift math | How has what the memory held about a topic moved over time? It rebuilds one history on a copy ([ADR: drift of a topic](drift-of-a-topic.md)). |
| `changes` | none: the temporal diff and Narrative do not fit | What changed in the memory between two times? It runs on the store ([ADR: changes between two times](changes-between-two-times.md)). |
| `trail` | Ariadne | How does one topic lead to another? |
| `unlinked` | Wormhole | Which memories are close in meaning, but tied by no entity or run? It runs on a copy with a vector index ([ADR: unlinked memories](unlinked-memories.md)). |

- A view that finds something to fix, such as `audit` or `duplicates`,
  answers with a suggested `memory` op. The assistant sends it with the
  `memory` tool. So the engine rules and the held writes apply as to any
  other write. No view writes the store itself, and no view adds an
  approval of its own.
- The history views copy each version with its valid time from
  `added_ms` and `ended_ms`. They get their own feature,
  `explore-history`, since a version history costs more to copy.
- A cache of copies comes last, once a view shows that a copy costs too
  much to build for each call.

### 4. A kernel and its proof

`littleguy_core::projection` holds the integer rules of a copy, and
`formal/verus/src/projection.rs` proves them:

- `admit`: a copy is built only when its rows fit the cap.
- `next_end`: each chunk is not empty, holds at most the chunk size, and
  stops at the end. The lemma `lemma_chunks_reach_the_end` shows that
  the chunks reach the last row.

### 5. A feature

`explore-copy` holds the views on a copy, on by default (ADR 0026). It
needs `explore`. A build without it offers no `themes` view, adds no
`count` key to the schema of the tool, and sweeps no folder of copies.

## Consequences

- The assistant can ask what its memory is mostly about, over all of it
  or near a topic.
- A `themes` call reads up to 2 000 vectors and builds a copy of them,
  under a second on the trial. A second call waits for the first copy.
- A store on disk gets a sibling folder, `<store>.copies`, that is empty
  between calls.
- The plan for the rest of the engines is one view per PR, each on the
  same copy.

## Planning

### Brainstorm

1. Run each engine on the store, and filter its output.
2. Copy the math of each engine into littleguy.
3. Run each engine on a throwaway copy of the scopes of the caller.
   (Chosen.)
4. Wait for a version of AletheiaDB with a node filter in each engine.

Idea 1 fills the answer with ended versions and other kinds, and its
cost grows with the whole history. It still fits an engine that returns
every match with no `k` and reads little: a later view can take it, and
its ADR says so. Idea 2 drops the engines that Mark asked for. Idea 4
waits on work that no one has planned.

### Reverse brainstorm

| Risk | Counter |
|---|---|
| A copy holds a node that the call does not ask for. | The rows come from the scope index of the store, or from `nearest`, which passes `keep`. A test writes a node in a scope that the call does not ask, and checks that no view shows it. |
| An answer shows an ended version. | The pool skips a node with `ended_ms`, and each row passes `keep` again after the engine. A test replaces a fact. `drift` counts ended facts in its centres and counts only. |
| An answer shows an id of the copy. | `Copy::real` maps each id back. A row with no map is dropped. |
| A copy grows past memory. | The cap refuses it whole, before it starts. |
| Two copies at once double the cost. | One semaphore for the process. The permit lives in the blocking task. |
| A commit holds too many entries. | Chunks of at most 1 000, proved to cover each row once. |
| A copy runs past its time. | The deadline is checked between chunks, and after the build. |
| A killed daemon leaves a log behind. | The open of the store sweeps `<store>.copies`. |
| A vector of the wrong size panics k-means. | The pool takes only finite vectors of the size of the store. |
| An engine panics. | The blocking task turns it into a `Tool` error, and the next call builds a new copy. |
