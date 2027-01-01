# ADR 0047: Memory on AletheiaDB

## Status

Accepted, 2026-11-27. Amended 2026-12-01: AletheiaDB 0.3 keeps the
temporal vector index over a reopen, and `[memory] history` turns it on
for `recall` (see "The temporal vector index" below). Amended
2026-12-08: a recall with no time finds the ended facts too (see "A recall
with no time" below). Amended 2026-12-08: a fact that the move from
`memory.db` writes is undated
([ADR: a moved fact has no add time](a-moved-fact-has-no-add-time.md)).
Amended 2026-12-15: the section `[fleet]` is `[durability]`
([ADR durability](durability.md)). The text of 2026-11-27 keeps the
old name.

## Context

The memory blocks and the episode log live in `memory.db` (ADR 0005). A
block goes into every prompt in full, and it has a size limit. So the
assistant forgets what does not fit: an entry that a later edit replaced
or removed, and an episode that the log evicted. It also has no way to find
an old fact by its meaning. A word search only finds the exact words.

[AletheiaDB](https://crates.io/crates/aletheiadb) is a bi-temporal graph
database with an HNSW vector index. Each node keeps every version, with the
time when it was true. `autumn-plugin-aletheiadb` 0.1 embeds it in an
autumn-web app and runs each call on a blocking thread.

`sqlite-vector-rs` was the first choice. It cannot link: it pins rusqlite
below 0.40, and autumn-web needs `libsqlite3-sys` 0.40. Its `register`
also loads a shared library at run time with `unsafe`.

The engine asks two things of a memory store:

- `MemoryStore::apply` keeps the edit key and the first result of the edit,
  an error included, in the same transaction.
- An `EpisodeLog` is one value with private fields. Each change is one
  transaction.

The plugin 0.1 has no call that writes more than one thing at once, so this
ADR adds `AletheiaDb::write` and `AletheiaDb::read` to it, in 0.1.1. A
reopened directory also failed to build its vector index, so 0.1.1 adds
`rebuild_vector_index` too.

AletheiaDB has three limits that shape the layout:

- One node keeps at most 1 000 versions by default. An update in place
  adds one.
- One transaction holds at most 50 000 operations.
- Its as-of vector search needs a temporal vector index. In 0.2 that index
  kept its snapshots in process memory, so a reopen started it empty, and
  it did not fill from the history (autumn-foundation/AletheiaDB#3888).
  0.3 fixes this: the engine records the settings and fills the index from
  the history at each open.

The plugin 0.2.0 exposes every engine setting in `[aletheiadb.database]`,
the version cap included, and the temporal vector index in
`[aletheiadb.temporal_vector]`. The store keeps the engine defaults: a node
per version bounds the history of each node whatever the cap, the way a
durable workflow continues as new. The temporal vector index waited for
#3888. The amendment below turns it on.

## Decision

- **The memory and the episode log move to AletheiaDB.** A directory
  `memory.aletheia/` beside `lg.db` holds them. `memory.db` keeps all the
  other tables: approvals, sent reports, goals and ideas, notes and the
  rest.
- **`[memory] backend` picks the store.** `aletheia` is the default when
  the `aletheia` feature is in the build, with `[durability]` too since
  ADR `aletheiadb-memory-is-durable` (it was no `[fleet]` before). `sqlite`
  keeps the old store. A config that asks for `aletheia` in a build
  without the feature fails `lg serve` at start.
- **The engine owns the rules.** A memory edit calls `memory::apply_to`
  and an episode change calls `EpisodeLog`, as in the SQLite store. One
  `AletheiaDb::write` keeps each result. A property test runs random edits
  on this store and on the engine's in-memory stores, and asserts the same
  answers.
- **One writer.** A store-wide lock runs the writes one at a time. A write
  transaction of AletheiaDB does not refuse two writers that each create a
  key that the other one looks for. The file `memory.aletheia.lock` keeps a
  second process out, because AletheiaDB does not lock its directory.
- **The graph.** Each node has its label in `kind` and its scope in
  `scope`, so a lookup by either one lists the nodes.

  | Label | One per | Holds |
  |---|---|---|
  | `MemoryScope` | scope | the blocks as one JSON value (small: each block has a limit) |
  | `Fact` | version of an entry | the block, the text, the flow labels, an embedding, the edit key and its run (amended 2026-12-08) |
  | `EditKey` | memory edit key | the key, the error or none, a sequence number |
  | `EpisodeLog` | scope | the generation, the drop count, the next sequence number, the newest episode (amended 2026-12-08) |
  | `Episode` | episode | the text, the time, how the op ended, an embedding |
  | `LogEntry` | episode in the log | the episode id, the consolidated flag, its place |
  | `LogKey` | key of the log | the key and its place |
  | `Derived` | derived fact hash | the hash and its place |
  | `EpisodeClear` | scope | the key of the last clear and what it cleared |

  - A node that changes at each op, `MemoryScope`, `EpisodeLog` and
    `EpisodeClear`, gets a new node for each version, and the old node is
    retracted. So no node gains a version per edit, and none reaches the
    cap of 1 000.
  - The store compares the blocks before and after an edit. An entry that
    appears gets a `Fact` node. An entry that goes away keeps its node: the
    store sets `ended_ms` and takes away its `live` key, so no later edit
    finds it as an entry. A replace links the new `Fact` to the old one in
    `replaces`, and with a `REPLACES` edge (amended 2026-12-08, [ADR: the
    memory writes its edges](memory-writes-its-edges.md)).
  - The episode log is split up, so a change writes only what changed. The
    log grows by one episode per op, and a node keeps every version. One
    value would write the whole log again for each op.
  - An `Episode` node stays when the log evicts its episode. Only its
    `LogEntry` goes. So the assistant can recall an episode that a
    consolidation pass never saw.
  - A memory clear retracts the facts and the keys of its scope. An
    episode clear retracts the episodes, the entries, the keys and the
    hashes of its scope. A retracted node leaves the vector index, so a
    recall now finds no cleared fact. Only the temporal vector index finds
    it as of a past time (amended 2026-12-01).
  - The edit keys keep the bound of the SQLite store, 4 096 for each scope.
- **Embeddings.** `[memory.embeddings]` names an endpoint that speaks the
  OpenAI `/v1/embeddings` API, a model, the dimensions and a house key for
  the bearer token. OpenAI, OpenRouter, Ollama and llama.cpp all speak it.
  With no section, a local hashing embedder of 256 dimensions runs. It
  finds shared words, not meaning, and needs no network.
  - The store embeds before it writes. An edit runs the rules on a copy,
    embeds each new entry, then takes the lock and writes. An embedding
    that fails leaves the node without one. The edit still lands.
  - An index pass at each start embeds each node that has no embedding.
  - The directory records the embedder and its dimensions. A start with
    other dimensions moves the memory to a new directory of that length
    ([ADR: the memory moves to new embeddings](memory-moves-to-new-embeddings.md)).
    Another model of the same dimensions embeds every node again at start.
- **The `recall` tool.** It embeds a query and returns the closest facts
  and episodes, with their scores, their times and whether each is still
  current. The facts live in the scope `agent:<id>` and the episodes in
  `agent:<id>:episodes`, as the engine names them. With no `as_of`, the
  recall keeps every fact, the ended ones too (amended 2026-12-08,
  below). An `as_of` time keeps
  the facts that were added before it and had not ended, and the episodes
  before it. So the assistant can find an entry that it replaced in March.
  The filter reads `added_ms`, `ended_ms` and `at_ms`. With `[memory]
  history`, the as-of search of AletheiaDB joins it (amended 2026-12-01).
  The `aletheia` feature holds the tool.
- **The first start moves the memory.** When the directory holds no
  scope and `memory.db` holds memory rows, the store copies each scope,
  each edit key, each episode log and each episode clear, in one
  transaction. A `Meta` node records the move, so it runs once.
  `memory.db` keeps no add time, so each moved fact is undated, and an
  `as_of` before the move finds it (amended 2026-12-08). The rows
  stay in `memory.db`, so `backend = "sqlite"` goes back to the memory as
  it was before the move. The `Meta` node keeps a digest of the moved
  rows: the label, the entries and the flow labels of each block, and the
  episode rows. It does not read the size of a block, because each start
  sets the sizes. When a later start finds other rows, AletheiaDB does not
  read them and logs a warning. A directory that moved before this change
  has no digest. Its next start keeps the digest of the rows that it finds
  as the baseline (amended 2026-12-15, issue 130). A full `memory.db` is
  about 15 000 operations,
  well below the cap of 50 000.
- **A reload resizes the blocks soon.** The assembly of the daemon cannot
  wait, so a reload sets the sizes of new scopes at once, and a task
  resizes the stored ones. A change of `backend` or `[memory.embeddings]`
  applies at the next start.
- **Not on a fleet yet.** `[fleet]` replicates one SQLite file (ADR 0017).
  The plugin's `fleet` feature replicates an AletheiaDB directory on the
  autumn-web database fleet, which F2 brings. F2 (ADR 0048) ships SQLite
  files only, so a later step adds the directory. Until then `backend =
  "aletheia"` with a `[fleet]` fails `lg serve` at start, and names
  `memory.backend`. Amended 2026-12-08: ADR
  `aletheiadb-memory-is-durable` ships the directory with `[durability]`,
  and AletheiaDB is the default memory there too.

```mermaid
sequenceDiagram
  participant A as assistant
  participant S as AletheiaStores
  participant E as embedder
  participant D as memory.aletheia
  A->>S: apply(scope, op, key)
  S->>S: rules on a copy: which entries are new?
  S->>E: embed the new entries
  S->>D: write: check the key, apply_to, keep the key, the blocks and the facts
  A->>S: recall(query, as_of)
  S->>E: embed the query
  S->>D: semantic search on Fact and Episode
  opt as_of and [memory] history above 0
    S->>D: semantic search as of the time, on the temporal index
    S->>D: read each hit now: is it still current?
  end
  S->>S: keep the scope, the kind and the time, each node once
```

### The temporal vector index (amended 2026-12-01)

AletheiaDB 0.3 and `autumn-plugin-aletheiadb` 0.3 fix #3888. The engine
records the settings of the temporal vector index in
`indexes/temporal_vector_indexes.dat`, and each open fills the index from
the history again.

- **`[memory] history` sets the snapshots.** It is a count, and 0 turns
  the index off. The default was 0: see the costs below. It is 10 000
  since AletheiaDB 0.4 (amended 2026-12-07, below). The store
  takes a snapshot at each write that changes a vector, as the fill from
  the history does, so an as-of search is exact. About one snapshot in 32
  is a full copy of the vector index. The others hold the vectors that
  changed since that copy.
- **An as-of recall joins two searches.** The live index with the time
  filter stays. It reaches back to the first fact, because an ended fact
  keeps its node and an evicted episode stays. The temporal index adds
  what the live index lost: the facts and the episodes that a clear
  retracted. It reads each hit as it was then, and the store reads it
  again now to say whether it is current. A node that both find counts
  once, with the higher score.
- **The store keeps ended facts in the live index.** Retracting them
  would make the live index smaller, but their history would then end at
  the oldest snapshot. The live filter keeps them without a bound.
- **A change of embedder hides the older snapshots.** They hold vectors
  of the old model, so a query vector of the new model reads noise there.
  The `Meta` node records the time of the change in `embedded_ms`, and a
  recall as of an earlier time reads only the live index. A directory
  from before the amendment records 0.
- **Other settings start the index again.** The engine refuses to turn
  the index on with other settings than it recorded. The index is derived
  data, so the store removes the record and opens again, and the engine
  fills the index from the history. `history = 0` removes the record
  before the open, because the engine otherwise turns the index on again.
- **A search that reads a gone node falls back.** The plugin reads each
  hit as of the time of the search. A snapshot taken just before a
  retraction can name a node that is gone then. The plugin then fails the
  search with `NotFound`. The store logs it and answers from the live
  index.

The costs, measured in a release build with 1 500 episodes (3 000 nodes
with the log entries) of 1 536 dimensions:

| `history` | 1 500 writes | a reopen | an as-of recall |
|---|---|---|---|
| 0 | 17 s | 0.9 s | 2 ms |
| 200 | 69 s | 8.6 s | 5 ms |
| 1 000 | 69 s | 24 s | 5 ms |

With 256 dimensions and `history = 1000`, the writes took 25 s and the
reopen 3.9 s. A full copy grows with the nodes of the store, and the store
never drops an episode. So the memory, the time of a start and the time
of a write grow as the store grows. The owner turns the index on when the
history of cleared items is worth that cost. autumn-foundation/AletheiaDB#3936
asks the engine to keep old snapshots on disk. Then the count would cost
no start time or write time, and the default can change.

### Snapshot tiers (amended 2026-12-07)

AletheiaDB 0.4 and `autumn-plugin-aletheiadb` 0.4 ship #3936 as ADR-0072.
A snapshot is now a change record. The newest 64 stay in memory, and the
older ones go to a spill file in the data directory. An open rebuilds the
records from the history and builds no HNSW. An as-of search scans a small
snapshot, or builds an HNSW on first use through a bounded cache.

So the default of `[memory] history` is now 10 000, the engine default, by
the owner's choice. An agent with no `history` key turns the index on at
its next start, and the engine fills it from the history. `history = 0`
still turns it off. Measured in a release build with 1 500 episodes of 256
dimensions:

| `history` | 1 500 writes | a reopen | an as-of recall | directory |
|---|---|---|---|---|
| 0 | 19.9 s | 0.22 s | 0.7 ms | 8.7 MB |
| 1 000 | 20.4 s | 0.24 s | 2.1 ms | 10.3 MB |
| 10 000 | 19.9 s | 0.23 s | 2.6 ms | 10.3 MB |

0.4 also fixes an open that failed with "a temporal rule was violated"
after a retract (AletheiaDB#3950).

### AletheiaDB 0.5 (amended 2026-12-24)

`autumn-plugin-aletheiadb` 0.6.0 brings AletheiaDB 0.5.0. A stored string
stays the same after a kill (AletheiaDB#4021), and a replay counts each
version one time (AletheiaDB#4072).

- **There is no way back.** 0.5.0 opens a directory of 0.4.0 in place. But
  0.4.0 refuses a directory after 0.5.0 wrote to it
  (`Unsupported WAL version: 17`). To go back to an older `lg`, stop
  `lg serve` and copy the directory before the upgrade.
- **The engine locks the directory too.** A second open fails, also from a
  tool such as `aletheia` that does not know the lock file of littleguy.
  The open then says that another process holds the directory. It does not
  take that error for a change of the temporal index settings.

### AletheiaDB 0.6 (amended 2026-12-27)

`autumn-plugin-aletheiadb` 0.7.0 brings AletheiaDB 0.6.0.

- **There is a way back to 0.5.** 0.6.0 opens a directory of 0.5.0 in place,
  and 0.5.0 opens it again, as long as it is below the size limits of 0.5.0.
- **The engine breaks a looped history itself**, so the module of littleguy
  that did it is gone (ADR
  [a looped history mends at open](a-looped-history-mends-at-open.md)).
- **A property index stays on disk.** A backup does not hold it, so each open
  still enables the indexes of the memory (ADR
  [the memory indexes its lookup keys](the-memory-indexes-its-lookup-keys.md)).

### AletheiaDB 0.7 (amended 2026-12-31)

`autumn-plugin-aletheiadb` 0.8.0 brings AletheiaDB 0.7.0.

- **There is no way back.** 0.6.0 refuses a directory after the first open
  with 0.7.0 (`Unsupported WAL version: 19`). An older `lg` then serves with
  the memory off and leaves the directory as it is. To go back, copy the
  directory before the upgrade. A backup of 0.7.0, such as the one that
  `[durability]` ships, restores on 0.6.0.
- **Old versions go to disk** (ADR
  [old history goes to disk](old-history-goes-to-disk.md)).
- **The log keeps each segment that no index save holds.** Before, a crash
  after about 640 MB of log since the last save lost the oldest commits.

### A recall with no time (amended 2026-12-08)

Issue 128: a recall with no `as_of` kept only the current facts. The tool
text promised the facts that the assistant replaced or removed. The
assistant does not always know when it changed a fact, so it found
nothing and answered "I have no record".

- **A recall with no `as_of` searches every time.** It keeps the current
  nodes and the ended nodes. Each hit says if it is current. The tool
  text tells the model never to give a hit that is not current as true,
  and never to follow the steps of an old skill or script.
- **`as_of` "now" searches only the current nodes.** A reader that shows
  only what is true now, such as agent-mud (ADR 0061), uses it.
- **Two versions of each named item at most.** A note, idea, goal, skill
  or script gets a new node for each version. A goal changes at each
  progress note. So a recall shows the closest version and the current
  version of each one. Old versions cannot fill the limit, and an old
  version cannot hide a goal that is still active.
- **`connect` searches now.** An ended node is no seed and no bridge.
- **Only a clear forgets.** A remove, a delete, a drop or a retire keeps
  the text, and a plain recall finds it. A clear retracts its nodes, so
  only an `as_of` time before the clear finds them, as before.
- `littleguy_core::recall_window::fits` holds the three windows (every
  time, now, a past time). A past time uses the one as-of rule,
  `littleguy_core::as_of::held`, so an undated fact keeps its reach back
  ([ADR: a moved fact has no add time](a-moved-fact-has-no-add-time.md)).
  `formal/verus/src/recall_window.rs` proves each window.

## Consequences

- A replaced or removed entry and an evicted episode stay in the file. The
  `recall` tool finds them by meaning.
- A clear tombstones the facts and the episodes: each one gets a
  retraction, and the store and `recall` treat it as gone. Its versions stay
  in the history, because AletheiaDB keeps history immutable by design.
  With `[memory] history`, a recall as of a time before the clear finds
  them, while the snapshots reach back that far.
- Each memory edit and each episode costs one embedding call when an
  endpoint is set. A call that fails costs no edit.
- The build gains AletheiaDB and its HNSW index. Without the `aletheia`
  feature, nothing of it compiles.
- AletheiaDB 0.2 did not close the old valid time on an update. 0.3 does,
  and the store still keeps to the rule below. The store
  never updates a `Fact` or an `Episode` to change what it says. It sets
  `ended_ms`, an embedding, or the consolidated flag of a `LogEntry`, once
  each, and it reads them only as they are now.
- The node count grows by one for each edit and each op, because each
  version of a scope or a log is a node. A later step can compact old
  versions when the engine gives a way.
- A step after F2 moves the directory onto the fleet through
  `AletheiaDbFleetPlugin` (ADR 0048).
