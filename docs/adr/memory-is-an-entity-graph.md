# ADR: Memory is an entity graph

## Status

Accepted, 2026-12-15. Roadmap entry
[memory-is-an-entity-graph](../roadmap/memory-is-an-entity-graph.md). It
builds on [ADR: the memory writes its edges](memory-writes-its-edges.md)
and amends [ADR 0049](0049-connect-by-meaning.md) and
[ADR: the health of the memory store](memory-health.md).

## Context

The memory is a graph in AletheiaDB, but littleguy uses it as a vector
store. Recall finds the nodes nearest to the query. `connect` takes the
centroid of the seeds. No read follows an edge. The edges of ADR
`memory-writes-its-edges` link records to records, not things to things.

A fact of consolidation already names its things. ADR
`a-newer-fact-replaces-the-older` writes each fact as
`<subject> | <relation> | <object> (date) [episodes: ...]`. So the store
can read the entities of a fact with no model call.

The research behind this ADR:

- **Graph memory systems.** Zep and Graphiti, Mem0g, A-MEM, HippoRAG 1
  and 2, LightRAG, GraphRAG and LazyGraphRAG, PathRAG and Synapse. A
  graph helps questions of two hops and more. It hurts questions of one
  hop when graph hits push out direct hits (Mem0g: 65.7 against 67.1 on
  one hop). Hubs are the main failure: each system that works divides
  by degree (HippoRAG node specificity, PathRAG and Synapse fan-out).
  Expansion to all neighbours with no weight is worse than none
  (HippoRAG ablation).
- **Extraction.** Each system that wins a benchmark pays a model call at
  each write. LazyGraphRAG extracts with no model at 0.1% of the cost.
  littleguy gets its triples from the pass that runs already, so it pays
  nothing more.
- **Personal knowledge.** Zettelkasten and evergreen notes: one claim per
  note, a fixed id, and links with context. Maps of content: hubs.
  PARA: an archive is a time, not a place, in a bitemporal store.
  Obsidian shows an unlinked mention to the person before it links.
- **Resolution and trust.** A destructive merge is hard to undo (Wikidata
  unmerge). `owl:sameAs` links are often wrong, and they are transitive.
  A poisoned relation on a hub reaches many queries (GraphRAG under
  Fire). Taint joins along a path (Denning 1976).

## Decision

### 1. Extraction: the store reads the triple

- A fact names its entities when its text has a key
  (`fact_key::key_len`). The kernel `littleguy_core::entity::triple`
  removes the date, the outside tag and the episode list. The subject and
  each object become entities. A subject that is not a name stops the
  extraction. An object that is not a name stays text.
- A name has at most 60 characters and 8 words. It is not a number and
  not a pointer word ("it", "they"). The object splits at each `;`. It
  splits at each `,` only into a list of three items or more, each of at
  most three words, with no digit. So "Paris, France" and "1,000" stay
  whole. One fact names at most 16 objects.
- The `memory` tool can write the same shape, such as
  `Mark | owns | zerg`. So the assistant can name entities itself.
- No model call runs at a write. Mentions in episodes are found by a
  word match (decision 4).

### 2. Schema: a few fixed labels, an open set of relations

| Node or edge | From | To | Holds |
|---|---|---|---|
| `Entity` | | | `scope`, `key`, `eid`, `name`, `outside` |
| `SUBJECT` | a `Fact` | its subject | `outside` |
| `OBJECT` | a `Fact` | each object | `outside` |
| `MENTIONS` | an `Episode` | an entity that it names | |
| `SAME_AS` | an entity | another entity | `by`, `at_ms` |

- The fact is the claim node. It keeps its text, its embedding and its
  relation. The relation text is open: no list of relations, and no list
  of entity kinds.
- An entity lives in the memory scope of its facts (`agent:<id>`). An
  episode of `agent:<id>:episodes` mentions the entities of `agent:<id>`.
- An entity has no embedding. Recall finds it through its facts.
- The node id is the identity. The `eid` is the scope and the key,
  joined: a write and a lookup find an entity by it. An entity changes in
  place at most once: when a clean fact first names it, `outside` goes
  from true to false, and `name` takes the spelling of the clean fact.
- The engine indexes `Entity` by `eid` and by `scope`, and `Episode` by
  `scope`. It keeps no index on disk, so each open enables them again.

### 3. Resolution: exact keys, and merges by the owner only

- The key is the name in lower case, with one space between words, no
  invisible character and no punctuation at the ends. An article at the
  start goes only when two words or more stay. So "The Hague" keeps it,
  and "The Who" is not "who".
- Two names with one key in one scope are one entity. This is a lookup,
  not a merge. It cannot split: for two people called Mark, the owner
  writes another subject, such as "Mark (plumber)".
- The key keeps its accents, so "Zoë" and "Zoé" are two entities. A read
  that finds no exact key looks for the one entity whose key differs only
  in accents (issue #471). No write does.
- Other names of one thing ("Mark" and "the owner") join only by an owner
  request: `memory_merge` writes a `SAME_AS` edge. `memory_unmerge` ends
  each `SAME_AS` edge of one entity. Nothing else changes, so an unmerge
  undoes a merge in one call, and the history keeps both. CLI:
  `lg memory merge <a> <b>`, `lg memory unmerge <name>`.
- A `SAME_AS` group holds at most 8 entities. A merge that makes a larger
  group, or joins two scopes, fails.
- No tool of the assistant writes `SAME_AS`. A tick cannot merge.

### 4. Trust: outside text never bridges

- A fact with the outside tag marks its `SUBJECT` and `OBJECT` edges
  `outside`. An entity that only such facts name is `outside`.
- An episode list is only a list at the end of an entry, with no `[` or
  `]` in it. So the outside tag that `held::with_tag` puts after other
  text stays a tag, and `triple` and `held::tagged` read the same mark.
- Recall never expands from an outside fact, and never through an
  outside entity. An outside fact can be the end of a path, never its
  middle. So a page cannot plant a hub that pulls its text into each
  recall.
- An episode never bridges. The store cannot read the outside mark of an
  episode: the mark is in `memory.db` (ADR
  `outside-text-is-held-apart`). So an episode is only the end of a
  recall path, and `connect` paths hold facts only.
- An episode mentions only entities that are not `outside`. A name of one
  word needs 4 characters or more. A name of one word with a capital
  letter matches only as written, so "the outside mark" does not mention
  the owner. A mention stands at word bounds, and `.`, `-`, `/`, `@`,
  `:`, `_` and `\` join words, so "littleguy-stores" does not mention
  littleguy. An episode holds at most 16 mentions. A specific name, of two
  words or more or with a capital letter, takes a place first, then the
  newest entity. So the common words of early facts do not take each
  place.
- A search reads the text once: it keeps the runs of word bytes of the
  text, and only a needle whose first run is there gets a full match. A
  match at word bounds starts with that run, so the check hides no
  mention. A property test checks it.
- A new clean entity links the newest 64 episodes that name it. So an
  episode that named a thing before it was an entity mentions it.
- A write reads only the edges of the writes before it. So each write
  keeps the mentions that it made, and makes no second edge.
- Outside text that names a clean entity gives the entity no degree,
  comes after its clean facts, and scores half as much. So a page that
  names a hub of the owner many times does not push the clean facts out.
- Each graph hit carries `via`: the entity that reached it, the fact of
  the vectors that named the entity (the seed), and `outside`. The
  `recall` and `connect` tools keep their `untrusted_input` label.
- Under `[memory] outside = "hold"`, the default, an outside fact is not
  in the store. Under `"off"`, an outside fact has no tag, so its edges
  show clean. The tag is the only signal that the store reads.

### 5. Migration: a background pass, from the nodes

- A background pass links each fact that has a triple and no `SUBJECT`
  edge, the ended facts too. It reads 512 nodes at a time. It runs at
  each open of `lg serve` and `lg run`, and does not block the open. So a fact that an older build
  or a build without the feature wrote gets its edges at the next open.
  It reads each fact at each open: the engine gives no sure order of node
  ids, so a mark of the last fact read could skip one.
- The mention step of the pass reads the texts with no lock. Only the
  writes of its edges, 256 episodes at a time, hold the write lock. A
  clear can retract an episode or an entity between the read and the
  write. The write skips it. When it skips an entity, the next chunk
  reads the entities again.
- Once, the pass then links the mentions of each episode, and records
  `entities = 1` on the `Meta` node. A new directory records it at once.
  The pass also completes an episode that a fact linked in part. It adds
  no second edge to one entity.
- A build without the feature writes episodes with no mention. So its
  open sets `entities = 0`, and the next build with the feature links
  them.
- An import from `memory.db` writes no entity, and it sets
  `entities = 0`. The pass links the facts and the mentions after it, so
  an import stays below the operation cap.
- Halfway through, recall still answers. The graph adds fewer hits.
- AletheiaDB gives an edge the time of its write. So an edge that the
  pass wrote starts at the pass. A recall as of a past time reads the
  current edges, and `keep` filters each node by its own times.
- A fact that ends keeps its edges. An end retracts no edge, so `as_of`
  and a recall of every time still reach it. Only a clear ends edges: a
  memory clear retracts the entities of its scope too, so the names of a
  cleared memory do not stay. It retracts them in writes of their own, so
  the last write of a clear stays the size that it had.

### 6. Engine rules: the store writes, Muse stays

- The store writes each entity and edge in the same transaction as its
  fact or episode. The links are known from the text, not inferred.
- Luna, Chimera and Alchemy stay off: they infer nodes and edges. Oracle
  ranks with an unseeded random walk, so recall does not use it. Muse
  stays for the bridges of `connect`.

### 7. Recall: vectors, then one entity hop

1. The vector search finds the seeds, as before.
2. Each of the 8 best seeds that is a clean fact gives its entities.
   Each clean entity and its `SAME_AS` group give the other facts that
   name them, and the episodes that mention them: at most 32 hits that
   pass `keep`, newest first. It reads at most 256 edges of one entity
   for them, so an ended fact or a hit out of the window does not take a
   place. The entity reads its edges once.
3. A hit of the graph scores `weigh(hop_score(seed, hops), degree)` in
   thousandths. A fact is one hop away, an episode two. `weigh` divides
   by `1 + log2(degree + 1)`, so a hub gives less. The degree counts the
   clean facts that name the entity, each version once.
   `formal/verus/src/entity.rs` proves that a graph hit never scores
   above its seed, that a longer path never scores more, and that a
   larger degree never gives more.
4. Each hit passes `keep`: the scope, the kind and the time of the
   recall.
5. Graph hits take at most a third of the limit, rounded up, and never
   the place of the best vector hit. The vector hits keep the rest. A
   graph hit cites its seed, so it takes a place only when its seed keeps
   one. A node that the vector search found keeps its vector score.
6. The `recall_floor` keeps a graph hit when its seed passes the floor:
   its score measures a link, not likeness. A seed under the floor gives
   no hit. The gate still asks if a hit fits.
7. The conflict check of a new fact recalls with no expansion. So graph
   hits do not change the facts that it compares.

### 8. `connect`: paths of facts

- Each topic resolves to the entities with its key, else to the entities
  of its seed fact.
- For each pair of topics, a breadth-first search finds the shortest
  chain of clean, current facts between them, at most 4 facts long. A
  `SAME_AS` step adds no fact, so the search puts it at the front of its
  queue (a 0-1 search). It visits at most 2 000 nodes and makes at most
  20 000 reads. An entity of more than 64 facts is never the middle of a
  path. Ties go to the lowest node ids.
- Each pair has an outcome: `path`, `no_path`, `no_entity` or
  `same_entity`, when both topics name one entity or one `SAME_AS`
  group. The answer never hides an empty result. A step shows the fact as
  it states the relation, `zerg -depends on-> littleguy`, a step read
  backwards as `<-`, and a merge as `-same as->`.
- The Muse bridges stay.

### 9. Health

- `memory_health` reports `entities` (the `Entity` label count of the
  planner) and `relations` (the `SUBJECT` edges: each fact version that
  links entities). The hourly sample keeps both, so zerg can chart them.
  The engine keeps no count of an edge label, so the health reads the
  `SUBJECT` edges of each entity once. An edit of a fact adds a relation,
  and an end removes none: the graph keeps each version.
- `Entity` browses as the other labels do.

### 10. A cargo feature

`entity-graph`, on by default. It needs `aletheia` and `fact-overwrite`.
A build without it writes no entity, expands no recall, and refuses
`memory_merge` and `memory_unmerge`.

## Consequences

- A recall finds a fact that shares no words with the query, when a
  fact that does names the same entity. The test
  `a_recall_finds_through_an_entity_what_the_vectors_miss` shows it.
- `connect` explains a link as a chain of facts, or says that none is
  there.
- An append reads the entities of its scope once, through the property
  index, and its text once. Its cost grows with the entities that the
  text can name, not with each byte of each name.
- The mention rules miss names of one short word, names in scripts
  without spaces, and names that the owner writes in another case.
- Later work: mentions from notes, ideas, goals and findings; a merge
  proposal for the owner; known entity names in the pass prompt, so the
  model reuses them.
